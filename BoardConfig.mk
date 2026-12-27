#
# SPDX-FileCopyrightText: The LineageOS Project
# SPDX-License-Identifier: Apache-2.0
#

DEVICE_PATH := device/oneplus/kebab_mainline
USES_DEVICE_ONEPLUS_KEBAB_MAINLINE := true

TARGET_BOOTLOADER_BOARD_NAME := kona
TARGET_USES_QTI_POWER_HAL := true
TARGET_BOARD_INFO_FILE := $(DEVICE_PATH)/board-info.txt
TARGET_GRAPHICS_EGL := angle
TARGET_GRAPHICS_VULKAN := mesa
BOARD_MESA3D_USES_MESON_BUILD := true
# Keep VINTF target-level at 7 (manifest_security.xml) for HIDL camera/keymaster/gatekeeper.

include device/mainline/qcom-common/BoardConfigMainlineQcomCommon.mk

# AVB
BOARD_AVB_ENABLE := true
BOARD_AVB_MAKE_VBMETA_IMAGE_ARGS += --flags 3

# Build
BUILD_BROKEN_ELF_PREBUILT_PRODUCT_COPY_FILES := true
BUILD_BROKEN_DUP_RULES := true

# Boot
BOARD_BOOT_HEADER_VERSION := 2
BOARD_MKBOOTIMG_ARGS := \
    --header_version $(BOARD_BOOT_HEADER_VERSION) \
    --kernel_offset 0x00008000 \
    --ramdisk_offset 0x20000000 \
    --dtb_offset 0x22000000 \
    --tags_offset 0x00000100
BOARD_KERNEL_BASE := 0x00000000
BOARD_KERNEL_PAGESIZE := 4096
BOARD_RAMDISK_USE_LZ4 := true
# OnePlus 8T ABL (lk_version=V1.0) reads only the 512-byte boot_img_hdr_v2
# cmdline field (511 chars + NUL) and ignores extra_cmdline. Keep this list
# well under 511 bytes so androidboot.hardware/fstab_suffix are never truncated.
BOARD_KERNEL_CMDLINE += \
    $(MAINLINE_QCOM_SOC_ANDROIDBOOT_PARAMS) \
    log_buf_len=4M panic=3 oops=panic printk.always_kmsg_dump=1 printk.devkmsg=on \
    arm-smmu.disable_bypass=0 swiotlb=2048 \
    service_locator.enable=1 \
    androidboot.usbcontroller=a600000.usb loop.max_part=7 \
    androidboot.hardware=kebab \
    androidboot.fstab_suffix=kebab \
    androidboot.vbmeta.device_state=unlocked \
    androidboot.init_fatal_reboot_target=bootloader \
    msm.separate_gpu_kms=1 \
    irqchip.gicv3_pseudo_nmi=1

BOARD_RECOVERY_KERNEL_CMDLINE := androidboot.bootmode=recovery

# Kernel (ACK 6.18 LTS inline build with gki_defconfig + kebab-android.config)
TARGET_KERNEL_SOURCE := kernel/oneplus/sm8250
TARGET_KERNEL_CONFIG := gki_defconfig kebab-android.config
BOARD_KERNEL_IMAGE_NAME := Image
TARGET_KERNEL_DTB := qcom/sm8250-oneplus-kebab.dtb
TARGET_KERNEL_EXT_MODULE_ROOT := vendor/qcom/opensource
TARGET_KERNEL_EXT_MODULES := camera-kernel

# DTB / DTBO
BOARD_INCLUDE_DTB_IN_BOOTIMG := true
BOARD_PREBUILT_DTBOIMAGE := $(DEVICE_PATH)/prebuilt/dtbo.img
BOARD_DTBOIMG_PARTITION_SIZE := 25165824

# Partitions - A/B
AB_OTA_UPDATER := true
AB_OTA_PARTITIONS += \
    boot \
    dtbo \
    odm \
    product \
    recovery \
    system \
    system_ext \
    vbmeta \
    vendor

# Partitions - Dynamic
BOARD_SUPER_PARTITION_GROUPS := oneplus_dynamic_partitions
BOARD_ONEPLUS_DYNAMIC_PARTITIONS_PARTITION_LIST := odm product system system_ext vendor
BOARD_ONEPLUS_DYNAMIC_PARTITIONS_SIZE := 7511998464
BOARD_SUPER_PARTITION_SIZE := 7516192768

# Partitions - Filesystems
BOARD_ODMIMAGE_FILE_SYSTEM_TYPE := erofs
BOARD_PRODUCTIMAGE_FILE_SYSTEM_TYPE := erofs
BOARD_SYSTEMIMAGE_FILE_SYSTEM_TYPE := erofs
BOARD_SYSTEM_EXTIMAGE_FILE_SYSTEM_TYPE := erofs
BOARD_VENDORIMAGE_FILE_SYSTEM_TYPE := erofs
BOARD_USES_METADATA_PARTITION := true
TARGET_USERIMAGES_USE_EXT4 := true
TARGET_USERIMAGES_USE_F2FS := true

# Partitions - Paths
TARGET_COPY_OUT_ODM := odm
TARGET_COPY_OUT_PRODUCT := product
TARGET_COPY_OUT_SYSTEM_EXT := system_ext
TARGET_COPY_OUT_VENDOR := vendor

# Partitions - Sizes
BOARD_BOOTIMAGE_PARTITION_SIZE := 100663296
BOARD_RECOVERYIMAGE_PARTITION_SIZE := 100663296
BOARD_USERDATAIMAGE_PARTITION_SIZE := 236009631744

# Recovery
BOARD_USES_FULL_RECOVERY_IMAGE := true
TARGET_RECOVERY_FSTAB := $(DEVICE_PATH)/init/fstab.kebab
TARGET_RECOVERY_PIXEL_FORMAT := RGBX_8888
TARGET_SCREEN_DENSITY := 450

# Properties
TARGET_VENDOR_PROP += $(DEVICE_PATH)/vendor.prop

# SELinux
SYSTEM_EXT_PRIVATE_SEPOLICY_DIRS += $(DEVICE_PATH)/sepolicy/private
BOARD_VENDOR_SEPOLICY_DIRS += $(DEVICE_PATH)/sepolicy/vendor
include hardware/oplus/sepolicy/mainline/SEPolicy.mk
-include hardware/samsung-ext/interfaces/sepolicy/SEPolicy.mk

# Wi-Fi (mainline ath11k_pci QCA6390 via pure-nl80211 IWifi AIDL V4 HAL)
# QCA6390 ath11k hw_params: num_vdevs = 2 + 1 (total <= 3, #channels <= 2).
# STA + AP + P2P fits in 3 vdevs; standalone dual-band AP_BRIDGED fits in 2 vdevs/2 channels.
BOARD_WLAN_DEVICE := desktop
WIFI_HAL_INTERFACE_COMBINATIONS := {{{STA}, 1}, {{AP}, 1}, {{P2P}, 1}},{{{AP_BRIDGED}, 1}}

# Bluetooth Audio (mainline ships no QTI AIDL BT audio provider; allow AOSP provider)
$(call soong_config_set_bool,android_hardware_bluetooth_audio,allow_aosp_provider,true)

# QTI Gralloc (hardware/qcom-caf/sm8850/display/hal/gralloc + libqdmetadata)
# Match stock SM8250 private_handle_t layout (reserved_size) and sm8850 fields
$(call soong_config_set_bool,qtidisplay,default,true)
$(call soong_config_set_bool,qtidisplay,gralloc4,true)
$(call soong_config_set,qtidisplay,gralloc_handle_has_reserved_size,true)
$(call soong_config_set,qtidisplay,gralloc_handle_has_custom_content_md_reserved_size,true)
$(call soong_config_set,qtidisplay,gralloc_handle_has_ubwcp_format,true)

# VINTF
DEVICE_MANIFEST_FILE += $(DEVICE_PATH)/configs/manifest_security.xml
DEVICE_MANIFEST_FILE += $(DEVICE_PATH)/configs/manifest_camera.xml
DEVICE_FRAMEWORK_COMPATIBILITY_MATRIX_FILE += $(DEVICE_PATH)/configs/framework_compatibility_matrix.xml
