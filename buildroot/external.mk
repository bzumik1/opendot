include $(sort $(wildcard $(BR2_EXTERNAL_OPENDOT_PATH)/package/*/*.mk))

OPENDOT_ECHO64_LINUX_DIR = $(BR2_EXTERNAL_OPENDOT_PATH)/board/cannoli/echo64/patches/mt8519-612
OPENDOT_LINUX_INPUTS = $(BR2_EXTERNAL_OPENDOT_PATH)/board/cannoli/linux-inputs.sh

define OPENDOT_LINUX_ECHO64_PATCHES
	sh $(OPENDOT_LINUX_INPUTS) record $(LINUX_DIR) "$(LINUX_KCONFIG_FRAGMENT_FILES)"
	$(foreach sub,drivers include sound,cp -a $(OPENDOT_ECHO64_LINUX_DIR)/$(sub)/. $(LINUX_DIR)/$(sub)/$(sep))
	for p in $(sort $(wildcard $(OPENDOT_ECHO64_LINUX_DIR)/[0-9][0-9][0-9][0-9]-*.patch)); do \
		echo "echo64 patch $$(basename $$p)"; \
		patch -d $(LINUX_DIR) -p1 --batch --forward --no-backup-if-mismatch < $$p || exit 1; \
	done
	if find $(LINUX_DIR) -name '*.rej' | grep -q .; then exit 1; fi
endef
LINUX_POST_EXTRACT_HOOKS += OPENDOT_LINUX_ECHO64_PATCHES

define OPENDOT_LINUX_ECHO64_SOURCES
	rm -rf $(LINUX_REDIST_SOURCES_DIR)/echo64-mt8519-612
	cp -a $(OPENDOT_ECHO64_LINUX_DIR) $(LINUX_REDIST_SOURCES_DIR)/echo64-mt8519-612
	cp $(BR2_EXTERNAL_OPENDOT_PATH)/board/cannoli/echo64/LICENSE \
		$(BR2_EXTERNAL_OPENDOT_PATH)/board/cannoli/echo64/NOTICE \
		$(LINUX_REDIST_SOURCES_DIR)/echo64-mt8519-612/
endef
LINUX_POST_LEGAL_INFO_HOOKS += OPENDOT_LINUX_ECHO64_SOURCES

$(LINUX_TARGET_CONFIGURE): | opendot-stage1

OPENDOT_SLOT_POLICY = $(if $(BR2_PACKAGE_OPENDOT_STAGE1_STOCK_LOADER),stock-loader,uboot)
OPENDOT_STAGE1_SRC = $(BR2_EXTERNAL_OPENDOT_PATH)/board/cannoli/stage1

OPENDOT_INSTALLER_KERNEL ?= 0
OPENDOT_INSTALLER_IMAGE = $(BINARIES_DIR)/cannoli-612-installer-Image
OPENDOT_INSTALLER_LINUX_DIR = $(BUILD_DIR)/opendot-installer-linux
OPENDOT_INSTALLER_SH = $(BR2_EXTERNAL_OPENDOT_PATH)/board/cannoli/installer-kernel.sh

ifeq ($(OPENDOT_INSTALLER_KERNEL),1)
define OPENDOT_BUILD_INSTALLER_KERNEL
	@$(call MESSAGE,"Building the kernel of the installer system")
	sh $(OPENDOT_INSTALLER_SH) prepare $(LINUX_DIR) $(OPENDOT_INSTALLER_LINUX_DIR)
	$(LINUX_MAKE_ENV) $(BR2_MAKE) $(LINUX_MAKE_FLAGS) -C $(OPENDOT_INSTALLER_LINUX_DIR) $(LINUX_TARGET_NAME)
	sh $(OPENDOT_INSTALLER_SH) finish $(LINUX_DIR) $(OPENDOT_INSTALLER_LINUX_DIR) $(OPENDOT_INSTALLER_IMAGE)
endef
else ifneq ($(OPENDOT_INSTALLER_KERNEL),0)
$(error OPENDOT_INSTALLER_KERNEL must be 0 or 1)
endif

.PHONY: opendot-bind-system opendot-bind-system-show-depends opendot-bind-system-show-info
opendot-bind-system: rootfs-squashfs $(LINUX_DIR)/.stamp_images_installed
	sh $(OPENDOT_LINUX_INPUTS) check $(LINUX_DIR) "$(LINUX_KCONFIG_FRAGMENT_FILES)"
	sh $(OPENDOT_STAGE1_SRC)/check-inputs.sh $(OPENDOT_STAGE1_DIR)
	@$(call MESSAGE,"Binding the kernel to rootfs.squashfs")
	$(EXTRA_ENV) sh $(OPENDOT_STAGE1_SRC)/bind-system.sh $(BINARIES_DIR)/rootfs.squashfs $(OPENDOT_SLOT_POLICY) \
		$(OPENDOT_STAGE1_DIR)/root $(BINARIES_DIR)/opendot-stage1.list $(BINARIES_DIR)/system-cannoli-base.manifest
	$(LINUX_MAKE_ENV) $(BR2_MAKE) $(LINUX_MAKE_FLAGS) -C $(LINUX_DIR) $(LINUX_TARGET_NAME)
	$(call LINUX_INSTALL_IMAGE,$(BINARIES_DIR))
	rm -rf $(OPENDOT_INSTALLER_IMAGE) $(OPENDOT_INSTALLER_LINUX_DIR)
	$(OPENDOT_BUILD_INSTALLER_KERNEL)

opendot-bind-system-show-depends:
	@echo rootfs-squashfs linux

opendot-bind-system-show-info:
	@:

ifeq ($(BR2_PACKAGE_OPENDOT_STAGE1),y)
TARGETS_ROOTFS += opendot-bind-system
endif

OPENDOT_BIND_SYSTEM_NAME = opendot-bind-system
OPENDOT_BIND_SYSTEM_TYPE = rootfs
OPENDOT_BIND_SYSTEM_DEPENDENCIES = rootfs-squashfs linux
