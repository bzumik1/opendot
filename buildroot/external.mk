include $(sort $(wildcard $(BR2_EXTERNAL_OPENDOT_PATH)/package/*/*.mk))

OPENDOT_ECHO64_LINUX_DIR = $(BR2_EXTERNAL_OPENDOT_PATH)/board/cannoli/echo64/patches/mt8519-612

define OPENDOT_LINUX_ECHO64_DROP_INS
	$(foreach sub,drivers include sound,cp -a $(OPENDOT_ECHO64_LINUX_DIR)/$(sub)/. $(LINUX_DIR)/$(sub)/$(sep))
endef
LINUX_POST_EXTRACT_HOOKS += OPENDOT_LINUX_ECHO64_DROP_INS
