# Common tasks. `make install` installs the app and puts the `solilog`
# command on the PATH:
# - macOS: builds Solilog.app, installs it in APP_DIR and links the command
#   into the app, so both stay in sync.
# - Linux: installs the binary in BIN_DIR, plus a desktop entry and an icon
#   in DATA_DIR, so the app shows up in the desktop's app launcher.
# Both then install or update the agent skill (`solilog skill install`), as
# anyone with only the binary would; it fails harmlessly when no coding
# agent is installed.

UNAME    ?= $(shell uname -s)
CARGO    ?= cargo
APP_ID   := dev.solilog.Solilog
BIN_DIR  ?= $(HOME)/.local/bin
APP_DIR  ?= /Applications
DATA_DIR ?= $(HOME)/.local/share

VERSION := $(shell sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
APP     := target/release/Solilog.app
DEV_APP := target/debug/Solilog Dev.app
DEV_ID  := $(APP_ID).dev
# Where Solilog Dev keeps its demo data; same as in dev-launcher.sh.
DEV_DIR  = $(shell getconf DARWIN_USER_TEMP_DIR)solilog-dev
MACOS   := packaging/macos
LINUX   := packaging/linux
DESKTOP := $(DATA_DIR)/applications/$(APP_ID).desktop
ICON    := $(DATA_DIR)/icons/hicolor/scalable/apps/$(APP_ID).svg

.PHONY: help run dev dev-app demo screenshot test test-core snapshots clippy check release cut-release bundle install uninstall icon clean

help: ## List the targets
	@grep -E '^[a-z-]+:.*## ' $(MAKEFILE_LIST) | awk -F ':.*## ' '{printf "  %-10s %s\n", $$1, $$2}'

run: ## Run the desktop app (debug build)
	$(CARGO) run

dev-app: ## Build "target/debug/Solilog Dev.app": a debug build with its own bundle id that never opens the real database (macOS)
ifneq ($(UNAME),Darwin)
	@echo "dev-app: macOS only" >&2; exit 1
endif
	$(CARGO) build -p solilog
	rm -rf "$(DEV_APP)"
	mkdir -p "$(DEV_APP)/Contents/MacOS" "$(DEV_APP)/Contents/Resources"
	cp target/debug/solilog "$(DEV_APP)/Contents/MacOS/solilog"
	sed 's|@REPO@|$(CURDIR)|g' $(MACOS)/dev-launcher.sh > "$(DEV_APP)/Contents/MacOS/solilog-dev"
	chmod +x "$(DEV_APP)/Contents/MacOS/solilog-dev"
	cp $(MACOS)/Solilog.icns "$(DEV_APP)/Contents/Resources/Solilog Dev.icns"
	sed -e 's/@VERSION@/$(VERSION)/g' \
	    -e 's|<string>$(APP_ID)</string>|<string>$(DEV_ID)</string>|' \
	    -e 's|<string>Solilog</string>|<string>Solilog Dev</string>|g' \
	    -e 's|<string>solilog</string>|<string>solilog-dev</string>|' \
	    $(MACOS)/Info.plist > "$(DEV_APP)/Contents/Info.plist"
	codesign --force --sign - "$(DEV_APP)"

dev: dev-app ## Open Solilog Dev on a fresh demo database, quitting a running one first (macOS)
	-osascript -e 'if application id "$(DEV_ID)" is running then quit app id "$(DEV_ID)"'
	rm -rf "$(DEV_DIR)"
	open -n "$(DEV_APP)"

demo: release ## Run the app on a fresh demo database
	@db="$$(mktemp -d)/solilog.db" && scripts/demo-db.sh "$$db" && SOLILOG_DB="$$db" target/release/solilog

screenshot: release ## Update the README screenshots from the demo data (macOS)
	scripts/screenshot.sh

test: ## Run all tests
	$(CARGO) test --workspace

test-core: ## Run the core tests only (fast, no gpui)
	$(CARGO) test -p solilog-core

snapshots: ## Update the CLI's JSON snapshots after an intended change (review the diff)
	SOLILOG_UPDATE_SNAPSHOTS=1 $(CARGO) test -p solilog --test cli_json

clippy: ## Lint, warnings as errors
	$(CARGO) clippy --workspace --all-targets -- -D warnings

check: test clippy ## Tests and lints

release: ## Release build of the binary
	$(CARGO) build --release -p solilog

cut-release: ## Version, commit and tag a release: make cut-release V=0.2.0 (see CHANGELOG.md)
	@[ -n "$(V)" ] || { echo "usage: make cut-release V=0.2.0" >&2; exit 1; }
	scripts/release.sh "$(V)"

bundle: release ## Build target/release/Solilog.app (macOS)
ifneq ($(UNAME),Darwin)
	@echo "bundle: macOS only (on Linux, \`make install\` installs the binary)" >&2; exit 1
endif
	rm -rf $(APP)
	mkdir -p $(APP)/Contents/MacOS $(APP)/Contents/Resources
	cp target/release/solilog $(APP)/Contents/MacOS/solilog
	cp $(MACOS)/Solilog.icns $(APP)/Contents/Resources/Solilog.icns
	sed 's/@VERSION@/$(VERSION)/g' $(MACOS)/Info.plist > $(APP)/Contents/Info.plist
	codesign --force --sign - $(APP)  # ad-hoc, so macOS treats it as one app

ifeq ($(UNAME),Darwin)
install: bundle ## Install the app and the `solilog` command
	-osascript -e 'if application "Solilog" is running then quit app "Solilog"'
	rm -rf "$(APP_DIR)/Solilog.app"
	ditto $(APP) "$(APP_DIR)/Solilog.app"
	mkdir -p "$(BIN_DIR)"
	ln -sf "$(APP_DIR)/Solilog.app/Contents/MacOS/solilog" "$(BIN_DIR)/solilog"
	-"$(BIN_DIR)/solilog" skill install
	@case ":$$PATH:" in *":$(BIN_DIR):"*) ;; *) echo "note: $(BIN_DIR) is not on your PATH";; esac
else
install: release
	mkdir -p "$(BIN_DIR)" "$(dir $(DESKTOP))" "$(dir $(ICON))"
# Replaced, not overwritten in place: a running app keeps its copy.
	rm -f "$(BIN_DIR)/solilog"
	cp target/release/solilog "$(BIN_DIR)/solilog"
	sed 's|@BIN@|$(BIN_DIR)/solilog|' $(LINUX)/$(APP_ID).desktop > "$(DESKTOP)"
	cp packaging/icon.svg "$(ICON)"
	@# Refresh the launcher's caches, where the desktop keeps them.
	@if command -v update-desktop-database >/dev/null; then update-desktop-database "$(dir $(DESKTOP))"; fi
	@if command -v gtk-update-icon-cache >/dev/null; then gtk-update-icon-cache -q -t "$(DATA_DIR)/icons/hicolor"; fi
	-"$(BIN_DIR)/solilog" skill install
	@case ":$$PATH:" in *":$(BIN_DIR):"*) ;; *) echo "note: $(BIN_DIR) is not on your PATH";; esac
endif

uninstall: ## Remove the app and the `solilog` command (the database is kept)
ifeq ($(UNAME),Darwin)
	rm -rf "$(APP_DIR)/Solilog.app"
else
	rm -f "$(DESKTOP)" "$(ICON)"
endif
	rm -f "$(BIN_DIR)/solilog"

icon: ## Regenerate the macOS .icns from packaging/icon.svg (needs rsvg-convert)
	$(MACOS)/icon.sh

clean: ## Remove build output
	$(CARGO) clean
