# SPDX-License-Identifier: GPL-2.0-or-later

od_diag_deps := MT8519_RAM_LOADER MTD_UBI DM_I2C SHA256 CONSOLE_RECORD WDT \
	CYCLIC
od_diag_deps += $(if $(CONFIG_USB_FUNCTION_FASTBOOT),FASTBOOT_OEM_BOARD,MT8519_EL3_LINUX)
od_diag_missing := $(foreach d,$(od_diag_deps),$(if $(filter y,$(CONFIG_$(d))),,$(d)))

ifeq ($(CONFIG_MT8519_RAM_LOADER)-$(CONFIG_USB_FUNCTION_FASTBOOT),y-)
ifneq ($(strip $(od_diag_missing)),)
$(error MT8519_RAM_LOADER without fastboot requires $(strip $(od_diag_missing)))
endif
endif

ifeq ($(CONFIG_USB_FUNCTION_FASTBOOT)$(CONFIG_MTD_UBI),yy)
ifneq ($(CONFIG_MT8519_RAM_LOADER),y)
$(error USB_FUNCTION_FASTBOOT with MTD_UBI requires MT8519_RAM_LOADER)
endif
endif

obj-y += cannoli.o
obj-y += opendot_ab.o
obj-y += opendot_diag.o
obj-y += opendot_fit.o
obj-$(if $(CONFIG_USB_FUNCTION_FASTBOOT),,$(CONFIG_MT8519_RAM_LOADER)) += opendot_ram_image.o
obj-y += opendot_stamp.o
obj-$(CONFIG_MTD_UBI) += fit_boot.o
obj-y += telemetry.o

ifeq ($(strip $(od_diag_missing)),)
obj-y += diag.o
ccflags-y += -DOD_DIAG
endif
