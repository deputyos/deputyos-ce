# SPDX-License-Identifier: Apache-2.0
#
# deputyOS CE image for QEMU x86_64 (q35, UEFI). Boots the pinned Debian 12
# cloud image, runs image/packer/playbook.yml (role `ce`) over SSH, seals the
# disk and writes build/packer-qemu-x86_64/ce-qemu-x86_64-<profile>.qcow2
# (compressed). Run through scripts/build-image.sh, which stages the guest
# binaries, profile, limits, providers and pinned downloads and passes the
# base image and versions from image/versions.toml.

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

variable "disk_size" {
  type        = string
  default     = "8G"
  description = "Virtual disk size; the qcow2 stores only used space."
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
  description = "Throwaway user cloud-init creates for the build session; removed when sealing."
}

source "qemu" "qemu-x86_64" {
  iso_url      = var.base_image_url
  iso_checksum = "sha512:${var.base_image_sha512}"

  disk_image       = true
  disk_size        = var.disk_size
  disk_compression = true
  format           = "qcow2"
  output_directory = "build/packer-qemu-x86_64"
  vm_name          = "ce-qemu-x86_64-${var.profile}.qcow2"

  qemu_binary         = "qemu-system-x86_64"
  machine_type        = "q35"
  cpus                = 2
  memory              = 4096
  accelerator         = var.accelerator
  use_default_display = false
  headless            = true
  firmware            = var.ovmf_firmware

  # NoCloud seed with the build user's key (scripts/build-image.sh).
  cd_files = ["${var.staging_dir}/cloud-init/user-data",
              "${var.staging_dir}/cloud-init/meta-data"]
  cd_label = "cidata"

  ssh_username         = var.ssh_username
  ssh_private_key_file = "${var.staging_dir}/ssh-key"
  ssh_timeout          = "15m"

  qemuargs = [
    ["-cpu", "max"],
    ["-device", "virtio-net-pci,netdev=user.0"],
    ["-serial", "file:build/packer-qemu-x86_64.serial.log"],
  ]

  shutdown_command = "sudo /usr/local/sbin/deputyos-seal-build-image"
}

build {
  name    = "qemu-x86_64"
  sources = ["source.qemu.qemu-x86_64"]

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
      "--extra-vars", "deputyos_hw=qemu-x86_64 deputyos_profile=${var.profile} deputyos_staging_dir=${var.staging_dir}",
    ]
  }
}
