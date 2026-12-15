.PHONY: help build release check test fmt install uninstall update upgrade dev version clean run publish-tag

# Colours
CYAN := \033[0;36m
GREEN := \033[0;32m
YELLOW := \033[0;33m
NC := \033[0m

# Everything installs under the user's own bin directory: updating never needs sudo
# and never depends on Homebrew. Override with `make BIN_DIR=/some/path`.
BIN_DIR ?= $(HOME)/.local/bin

# launchd manages the macOS service; there is no other supported supervisor.
SERVICE_LABEL := club.gclmit.securefox
SERVICE_PLIST := $(HOME)/Library/LaunchAgents/$(SERVICE_LABEL).plist

help:
	@echo "$(CYAN)SecureFox - Build & Install$(NC)"
	@echo ""
	@echo "$(GREEN)Build$(NC)"
	@echo "  build     - Debug build"
	@echo "  release   - Release build (vendored OpenSSL, no Homebrew dylibs)"
	@echo "  check     - cargo check --all-targets"
	@echo "  test      - Run the Rust test suite"
	@echo "  fmt       - cargo fmt"
	@echo ""
	@echo "$(GREEN)Install (no sudo)$(NC)"
	@echo "  install   - Install to $(BIN_DIR) plus the 'sfox' alias"
	@echo "  uninstall - Remove the binary and alias"
	@echo "  update    - Rebuild, reinstall and restart launchd"
	@echo "  dev       - Rebuild and reinstall without touching the service"
	@echo "  version   - Show installed version"
	@echo ""
	@echo "$(GREEN)Development$(NC)"
	@echo "  run       - Run from source (debug)"
	@echo "  clean     - Remove build artifacts"

build:
	@echo "$(CYAN)Building debug version...$(NC)"
	cargo build
	@echo "$(GREEN)✓ Debug build complete$(NC)"

# Static OpenSSL/libgit2: the release binary must not link Homebrew libraries.
release:
	@echo "$(CYAN)Building release version (vendored-ssl)...$(NC)"
	cargo build --release -p securefox-cli --features vendored-ssl
	@echo "$(GREEN)✓ Release build complete$(NC)"

check:
	cargo check --all-targets

test:
	cargo test --workspace

fmt:
	cargo fmt --all

install: release
	@mkdir -p $(BIN_DIR)
	@cp target/release/securefox $(BIN_DIR)/securefox
	@chmod +x $(BIN_DIR)/securefox
	@ln -sf securefox $(BIN_DIR)/sfox
	@echo "$(GREEN)✓ Installed$(NC)"
	@echo "  binary: $(BIN_DIR)/securefox"
	@echo "  alias:  $(BIN_DIR)/sfox"
	@echo ""
	@echo "Register the service with:"
	@echo "  $(BIN_DIR)/sfox service install"

uninstall:
	@rm -f $(BIN_DIR)/securefox $(BIN_DIR)/sfox
	@echo "$(GREEN)✓ Removed $(BIN_DIR)/securefox and sfox$(NC)"

update: release
	@echo "$(CYAN)Stopping launchd service (if running)...$(NC)"
	@launchctl bootout gui/$$(id -u)/$(SERVICE_LABEL) 2>/dev/null || true
	@mkdir -p $(BIN_DIR)
	@cp target/release/securefox $(BIN_DIR)/securefox
	@chmod +x $(BIN_DIR)/securefox
	@ln -sf securefox $(BIN_DIR)/sfox
	@echo "$(GREEN)✓ Binary updated$(NC)"
	@if [ -f $(SERVICE_PLIST) ]; then \
		echo "$(CYAN)Restarting launchd service...$(NC)"; \
		launchctl bootstrap gui/$$(id -u) $(SERVICE_PLIST) 2>/dev/null || true; \
		echo "$(GREEN)✓ Service restarted$(NC)"; \
	else \
		echo "Service not registered yet. Run: sfox service install"; \
	fi
	@$(BIN_DIR)/securefox --version

upgrade: update

dev: release
	@mkdir -p $(BIN_DIR)
	@cp target/release/securefox $(BIN_DIR)/securefox
	@chmod +x $(BIN_DIR)/securefox
	@ln -sf securefox $(BIN_DIR)/sfox
	@echo "$(GREEN)✓ Updated (service left untouched)$(NC)"

version:
	@if [ -x $(BIN_DIR)/securefox ]; then \
		$(BIN_DIR)/securefox --version; \
	else \
		echo "$(YELLOW)Not installed. Run 'make install'.$(NC)"; \
	fi

clean:
	cargo clean

run:
	cargo run --

# Publish a release: bump versions, commit, tag, push.
# Usage: make publish-tag VERSION=1.0.7
publish-tag:
ifndef VERSION
	$(error VERSION is required. Usage: make publish-tag VERSION=1.0.7)
endif
	@git diff --quiet || { echo "$(YELLOW)Uncommitted changes; commit first.$(NC)"; exit 1; }
	@sed -i '' 's/^version = ".*"/version = "$(VERSION)"/' Cargo.toml
	@sed -i '' 's/"version": ".*"/"version": "$(VERSION)"/' extension/package.json
	@cargo build --quiet
	@git add Cargo.toml extension/package.json
	@git commit -m "chore: bump version to $(VERSION)"
	@git tag -f v$(VERSION)
	@git push origin main
	@git push -f origin v$(VERSION)
	@echo "$(GREEN)✓ v$(VERSION) published$(NC)"
