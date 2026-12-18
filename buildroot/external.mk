include $(sort $(wildcard $(BR2_EXTERNAL_OPENDOT_PATH)/package/*/*.mk))

OPENDOT_ECHO64_LINUX_DIR = $(BR2_EXTERNAL_OPENDOT_PATH)/board/cannoli/echo64/patches/mt8519-612

define OPENDOT_LINUX_ECHO64_PATCHES
	$(foreach sub,drivers include sound,cp -a $(OPENDOT_ECHO64_LINUX_DIR)/$(sub)/. $(LINUX_DIR)/$(sub)/$(sep))
	for p in $(sort $(wildcard $(OPENDOT_ECHO64_LINUX_DIR)/[0-9][0-9][0-9][0-9]-*.patch)); do \
		echo "echo64 patch $$(basename $$p)"; \
		patch -d $(LINUX_DIR) -p1 --batch --forward --no-backup-if-mismatch < $$p || exit 1; \
	done
	if find $(LINUX_DIR) -name '*.rej' | grep -q .; then exit 1; fi
endef
LINUX_POST_EXTRACT_HOOKS += OPENDOT_LINUX_ECHO64_PATCHES

$(LINUX_TARGET_CONFIGURE): | opendot-stage1
