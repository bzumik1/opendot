OPENDOT_IMPROV_BLE_VERSION = 0.1.0
OPENDOT_IMPROV_BLE_ROOT = $(abspath $(BR2_EXTERNAL_OPENDOT_PATH)/..)
OPENDOT_IMPROV_BLE_SITE = $(OPENDOT_IMPROV_BLE_ROOT)/improv-ble
OPENDOT_IMPROV_BLE_SITE_METHOD = local
OPENDOT_IMPROV_BLE_LICENSE = MIT or Apache-2.0
OPENDOT_IMPROV_BLE_LICENSE_FILES = LICENSE-MIT LICENSE-APACHE
OPENDOT_IMPROV_BLE_RUST_TARGET = aarch64-unknown-linux-musl
OPENDOT_IMPROV_BLE_CARGO_HOME = $(or $(CARGO_HOME),$(HOME)/.cargo)
OPENDOT_IMPROV_BLE_CARGO = env -i HOME="$(HOME)" PATH="$(BR_PATH)" \
	RUSTUP_HOME="$(or $(RUSTUP_HOME),$(HOME)/.rustup)" \
	CARGO_HOME="$(OPENDOT_IMPROV_BLE_CARGO_HOME)" \
	CARGO_TARGET_DIR="$(@D)/target" \
	SOURCE_DATE_EPOCH="$(or $(SOURCE_DATE_EPOCH),0)" \
	RUSTFLAGS="--remap-path-prefix=$(OPENDOT_IMPROV_BLE_ROOT)=/opendot --remap-path-prefix=$(OPENDOT_IMPROV_BLE_CARGO_HOME)=/cargo" \
	CC_aarch64_unknown_linux_musl="$(TARGET_CC)" \
	AR_aarch64_unknown_linux_musl="$(TARGET_AR)" \
	CFLAGS_aarch64_unknown_linux_musl="--sysroot=$(STAGING_DIR)" \
	cargo build --release --locked --target $(OPENDOT_IMPROV_BLE_RUST_TARGET) \
	--message-format=json-render-diagnostics

define OPENDOT_IMPROV_BLE_COPY_LICENCES
	cp $(OPENDOT_IMPROV_BLE_ROOT)/LICENSE-MIT $(OPENDOT_IMPROV_BLE_ROOT)/LICENSE-APACHE $(@D)/
endef
OPENDOT_IMPROV_BLE_POST_RSYNC_HOOKS += OPENDOT_IMPROV_BLE_COPY_LICENCES

define OPENDOT_IMPROV_BLE_LINUX_CONFIG_FIXUPS
	$(call KCONFIG_ENABLE_OPT,CONFIG_BT)
	$(call KCONFIG_ENABLE_OPT,CONFIG_BT_LE)
	$(call KCONFIG_ENABLE_OPT,CONFIG_BT_MTKSDIO)
	$(call KCONFIG_ENABLE_OPT,CONFIG_RFKILL)
	$(call KCONFIG_ENABLE_OPT,CONFIG_INPUT_EVDEV)
endef

define OPENDOT_IMPROV_BLE_BUILD_CMDS
	cd $(OPENDOT_IMPROV_BLE_ROOT) && $(OPENDOT_IMPROV_BLE_CARGO) \
		-p opendot-peripherals --features improv-store --bin opendot-improv \
		> $(@D)/notices.json
	cd $(OPENDOT_IMPROV_BLE_ROOT) && python3 -I tools/agent-notices.py improv \
		$(@D)/notices.json $(@D)/crates.txt
	cd $(OPENDOT_IMPROV_BLE_ROOT) && $(OPENDOT_IMPROV_BLE_CARGO) \
		-p improv-ble --bin opendot-improv-ble > $(@D)/build.json
endef

define OPENDOT_IMPROV_BLE_INSTALL_TARGET_CMDS
	$(INSTALL) -D -m 0755 \
		$(@D)/target/$(OPENDOT_IMPROV_BLE_RUST_TARGET)/release/opendot-improv-ble \
		$(TARGET_DIR)/usr/bin/opendot-improv-ble
	$(INSTALL) -D -m 0644 $(@D)/crates.txt \
		$(TARGET_DIR)/usr/share/licenses/opendot-improv-ble/crates.txt
endef

define OPENDOT_IMPROV_BLE_INSTALL_INIT_SYSV
	$(INSTALL) -D -m 0755 $(OPENDOT_IMPROV_BLE_PKGDIR)/S43opendot-improv-ble \
		$(TARGET_DIR)/etc/init.d/S43opendot-improv-ble
endef

$(eval $(generic-package))

ifeq ($(BR2_PACKAGE_OPENDOT_IMPROV_BLE),y)
ifeq ($(BR_BUILDING)$(OPENDOT_IMPROV),y1)
$(error opendot-improv-ble cannot be combined with OPENDOT_IMPROV=1)
endif
$(OPENDOT_IMPROV_BLE_TARGET_BUILD): $(shell find \
	$(addprefix $(OPENDOT_IMPROV_BLE_ROOT)/,.cargo/config.toml Cargo.toml Cargo.lock improv-ble peripherals tools/agent-notices.py))
$(OPENDOT_IMPROV_BLE_TARGET_INSTALL_TARGET): $(OPENDOT_IMPROV_BLE_PKGDIR)/S43opendot-improv-ble
else
define OPENDOT_IMPROV_BLE_REMOVE
	rm -rf $(TARGET_DIR)/usr/share/licenses/opendot-improv-ble
	rm -f $(TARGET_DIR)/usr/bin/opendot-improv-ble \
		$(TARGET_DIR)/etc/init.d/S43opendot-improv-ble \
		$(OPENDOT_IMPROV_BLE_TARGET_INSTALL_TARGET) $(OPENDOT_IMPROV_BLE_TARGET_INSTALL)
endef
TARGET_FINALIZE_HOOKS += OPENDOT_IMPROV_BLE_REMOVE
endif
