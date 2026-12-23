OPENDOT_STAGE1_SITE = $(BR2_EXTERNAL_OPENDOT_PATH)/board/cannoli/stage1
OPENDOT_STAGE1_SITE_METHOD = local
OPENDOT_STAGE1_LICENSE = GPL-2.0-only
OPENDOT_STAGE1_LICENSE_FILES = GPL-2.0-only.txt
OPENDOT_STAGE1_DEPENDENCIES = busybox mtd opendot-mt7663-firmware wireless-regdb host-zstd
OPENDOT_STAGE1_INSTALL_TARGET = NO
OPENDOT_STAGE1_INSTALL_IMAGES = YES

define OPENDOT_STAGE1_COPY_LICENCE
	cp $(BR2_EXTERNAL_OPENDOT_PATH)/../LICENSES/GPL-2.0-only.txt $(@D)/
endef
OPENDOT_STAGE1_POST_RSYNC_HOOKS += OPENDOT_STAGE1_COPY_LICENCE

define OPENDOT_STAGE1_BUILD_CMDS
	$(TARGET_CC) $(TARGET_CFLAGS) $(TARGET_LDFLAGS) -static -s -Wall -Wextra -Werror \
		-o $(@D)/opendot-watchdogd $(@D)/opendot-watchdogd.c
	cd $(@D) && sha256sum opendot-watchdogd.c opendot-watchdogd > .opendot-watchdog
endef

define OPENDOT_STAGE1_INSTALL_IMAGES_CMDS
	mkdir -p $(BINARIES_DIR)
	$(@D)/assemble.sh $(TARGET_DIR) $(@D) $(BUSYBOX_DIR)/.config \
		$(BINARIES_DIR)/opendot-stage1.list $(TARGET_STRIP)
endef

$(eval $(generic-package))
