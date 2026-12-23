OPENDOT_ECHO64_MIC_VERSION = f42fe4edf980d4a2bbf0dd31d328e5c37efd9f66
OPENDOT_ECHO64_MIC_SITE = $(BR2_EXTERNAL_OPENDOT_PATH)/board/cannoli/echo64/mic
OPENDOT_ECHO64_MIC_SITE_METHOD = local
OPENDOT_ECHO64_MIC_LICENSE = GPL-2.0-only
OPENDOT_ECHO64_MIC_LICENSE_FILES = LICENSE SOURCE

OPENDOT_ECHO64_MIC_RELEASE_CFLAGS = $(filter-out -O%,$(TARGET_CFLAGS)) \
	-mcpu=cortex-a55 -O3 -ffunction-sections -fdata-sections

define OPENDOT_ECHO64_MIC_BUILD_CMDS
	$(TARGET_MAKE_ENV) $(MAKE) -C $(@D) clean
	$(TARGET_MAKE_ENV) $(MAKE) -C $(@D) CC="$(TARGET_CC)" \
		RELEASE_CFLAGS="$(OPENDOT_ECHO64_MIC_RELEASE_CFLAGS)" release
endef

define OPENDOT_ECHO64_MIC_INSTALL_TARGET_CMDS
	@if [ -z "$(OPENDOT_REVISION)" ]; then \
		echo "OPENDOT_REVISION must name the Git revision for the source notice" >&2; \
		exit 1; \
	fi
	$(INSTALL) -D -m 0755 $(@D)/echo-micd $(TARGET_DIR)/usr/bin/echo-micd
	$(INSTALL) -D -m 0644 $(@D)/LICENSE $(TARGET_DIR)/usr/share/licenses/echo-micd/LICENSE
	$(INSTALL) -D -m 0644 $(@D)/SOURCE $(TARGET_DIR)/usr/share/licenses/echo-micd/SOURCE
	printf '\nRevision: %s\n' "$(OPENDOT_REVISION)" \
		>> $(TARGET_DIR)/usr/share/licenses/echo-micd/SOURCE
endef

define OPENDOT_ECHO64_MIC_USERS
	echo-micd 760 echo-micd 760 * - - - OpenDot microphone processing
endef

OPENDOT_ECHO64_MIC_FORBIDDEN = \
	etc/init.d/S59opendot-echo-micd \
	usr/sbin/opendot-echo-micd-supervise \
	usr/bin/echo-mic-ctl \
	usr/lib/alsa-lib/libasound_module_pcm_echo_mic.so \
	etc/alsa/conf.d/41-echo64-mic.conf \
	usr/lib/alsa-lib/libasound_module_pcm_cannoli_dsp.so \
	usr/bin/echo-dsp-ctl \
	usr/bin/echo-dsp-play \
	etc/alsa/conf.d/40-echo64-dsp.conf

ifneq ($(BR2_PACKAGE_OPENDOT_ECHO64_MIC),y)
OPENDOT_ECHO64_MIC_FORBIDDEN += usr/bin/echo-micd
endif

define OPENDOT_ECHO64_MIC_CHECK_TARGET
	@for f in $(OPENDOT_ECHO64_MIC_FORBIDDEN); do \
		if [ -e "$(TARGET_DIR)/$$f" ]; then \
			echo "/$$f is left over from an earlier build; clean the output directory" >&2; exit 1; \
		fi; \
	done
endef
TARGET_FINALIZE_HOOKS += OPENDOT_ECHO64_MIC_CHECK_TARGET

$(eval $(generic-package))
