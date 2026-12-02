# SPDX-License-Identifier: Apache-2.0
#
# deputyOS CE WSL2 distro. A WSL2 distro is a root filesystem tarball:
# Windows supplies the kernel and `wsl --import` unpacks it. The role needs a
# running systemd, so this bakes like qemu-x86_64:
#   1. boot the pinned Debian 12 amd64 cloud image in QEMU;
#   2. run image/packer/playbook.yml with deputyos_hw=wsl2;
#   3. image/scripts/wsl2-rootfs.sh copies the provisioned root filesystem
#      inside the VM and turns the copy into a WSL distro;
#   4. image/scripts/wsl2-export.sh streams it out over SSH, checks it and
#      writes build/ce-wsl2-<profile>.tar.gz. The VM disk is thrown away.

packer {
  required_version = ">= 1.10.0"
  required_plugins {
    qemu = {
      source  = "github.com/hashicorp/qemu"
      version = "= 1.1.8"
    }
    ansible = {
      source  = "github.com/hashicorp/ansible"
      version = "= 1.1.6"
    }
  }
}

variable "profile" {
  type        = string
  description = "Agent platform: hermes, openclaw or zeroclaw."
}

variable "staging_dir" {
  type        = string
  description = "Folder scripts/build-image.sh fills (binaries, profile, downloads, versions.yml)."
}

variable "base_image_url" {
  type        = string
  description = "Pinned Debian 12 generic amd64 cloud image (image/versions.toml)."
}

variable "base_image_sha512" {
  type        = string
  description = "Its SHA512 from cloud.debian.org (image/versions.toml)."
}

# The WSL copy lives on the same disk, so it needs about twice the room.
variable "disk_size" {
  type        = string
  default     = "16G"
  description = "Build VM disk size (holds the system and its WSL copy)."
}

variable "accelerator" {
  type        = string
  default     = "kvm"
  description = "kvm on Linux hosts with /dev/kvm, tcg otherwise (slow)."
}

variable "ovmf_firmware" {
  type        = string
  default     = "/usr/share/ovmf/OVMF.fd"
  description = "UEFI firmware on the build machine (the builder container has it)."
}

variable "ssh_username" {
  type        = string
  default     = "deputyos-build"
  description = "Throwaway user cloud-init creates for the build session."
}

source "qemu" "wsl2" {
  iso_url      = var.base_image_url
  iso_checksum = "sha512:${var.base_image_sha512}"

  disk_image       = true
  disk_size        = var.disk_size
  format           = "qcow2"
  output_directory = "build/packer-wsl2"
  vm_name          = "ce-wsl2-${var.profile}.qcow2"

  qemu_binary         = "qemu-system-x86_64"
  machine_type        = "q35"
  cpus                = 2
  memory              = 4096
  accelerator         = var.accelerator
  use_default_display = false
  headless            = true
  firmware            = var.ovmf_firmware

  cd_files = ["${var.staging_dir}/cloud-init/user-data",
              "${var.staging_dir}/cloud-init/meta-data"]
  cd_label = "cidata"

  ssh_username         = var.ssh_username
  ssh_private_key_file = "${var.staging_dir}/ssh-key"
  ssh_timeout          = "15m"

  qemuargs = [
    ["-cpu", "max"],
    ["-device", "virtio-net-pci,netdev=user.0"],
    ["-serial", "file:build/packer-wsl2.serial.log"],
  ]

  # The VM disk is not the artefact; nothing to seal.
  shutdown_command = "sudo systemctl poweroff"
}

build {
  name    = "wsl2"
  sources = ["source.qemu.wsl2"]

  provisioner "ansible" {
    playbook_file    = "image/packer/playbook.yml"
    user             = var.ssh_username
    use_proxy        = false
    ansible_env_vars = [
      "ANSIBLE_ROLES_PATH=image/ansible/roles",
      "ANSIBLE_HOST_KEY_CHECKING=False",
      "ANSIBLE_NOCOLOR=1",
      "ANSIBLE_PIPELINING=1",
      # Nothing written to a known_hosts file: the build VM is throwaway.
      "ANSIBLE_SSH_ARGS=-o ControlMaster=auto -o ControlPersist=60s -o UserKnownHostsFile=/dev/null",
    ]
    extra_arguments = [
      "--extra-vars", "@${var.staging_dir}/versions.yml",
      "--extra-vars", "deputyos_hw=wsl2 deputyos_profile=${var.profile} deputyos_staging_dir=${var.staging_dir}",
    ]
  }

  provisioner "file" {
    source      = "image/scripts/wsl2-rootfs.sh"
    destination = "/tmp/wsl2-rootfs.sh"
  }

  # Uploaded as /tmp/rootfs.
  provisioner "file" {
    source      = "image/wsl/rootfs"
    destination = "/tmp/"
  }

  provisioner "shell" {
    inline = ["sudo bash /tmp/wsl2-rootfs.sh ${var.ssh_username} /tmp/rootfs"]
  }

  provisioner "shell-local" {
    inline = ["bash image/scripts/wsl2-export.sh"]
    environment_vars = [
      "WSL2_SSH_HOST=${build.Host}",
      "WSL2_SSH_PORT=${build.Port}",
      "WSL2_SSH_USER=${var.ssh_username}",
      "WSL2_SSH_KEY=${var.staging_dir}/ssh-key",
      "WSL2_OUTPUT=build/ce-wsl2-${var.profile}.tar.gz",
    ]
  }

  # Only the tarball is kept.
  post-processor "shell-local" {
    inline = ["rm -rf build/packer-wsl2"]
  }
}
