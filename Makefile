# SPDX-License-Identifier: Apache-2.0
# deputyOS CE — image targets. See docs/images.md.

SHELL := /usr/bin/env bash
.SHELLFLAGS := -eu -o pipefail -c
.DEFAULT_GOAL := help

TARGET  ?= qemu-x86_64
PROFILE ?= zeroclaw
KEY     ?=

.PHONY: help image sign try image-clean

help: ## Show this help.
	@grep -E '^[a-zA-Z_-]+:.*## ' $(MAKEFILE_LIST) | \
	  awk -F':.*## ' '{printf "  %-14s %s\n", $$1, $$2}'
	@echo
	@echo "  TARGET=qemu-x86_64|qemu-aarch64|wsl2 (default $(TARGET))"
	@echo "  PROFILE=hermes|openclaw|zeroclaw (default $(PROFILE))"

image: ## Build an agent image: make image TARGET=qemu-x86_64 PROFILE=zeroclaw
	bash scripts/build-image.sh $(TARGET) $(PROFILE)

sign: ## Sign build/release with your own minisign key (KEY=path to use another key)
	bash scripts/sign-image.sh $(if $(KEY),--key $(KEY),)

try: ## Boot a built image in QEMU for a quick look (throwaway snapshot)
	bash image/scripts/try.sh $(TARGET) $(PROFILE)

image-clean: ## Remove image build outputs and caches (keeps build/release)
	rm -rf build/staging build/cache build/packer-* build/try target/bookworm
