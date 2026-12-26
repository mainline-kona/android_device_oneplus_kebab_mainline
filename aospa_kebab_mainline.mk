#
# SPDX-FileCopyrightText: The LineageOS Project
# SPDX-License-Identifier: Apache-2.0
#

# Inherit from those products. Most specific first.
$(call inherit-product, $(SRC_TARGET_DIR)/product/core_64_bit_only.mk)
TARGET_SUPPORTS_OMX_SERVICE := false
$(call inherit-product, $(SRC_TARGET_DIR)/product/full_base_telephony.mk)

# Inherit from kebab mainline device
$(call inherit-product, device/oneplus/kebab_mainline/device.mk)

# Prevent device/qcom/common/common.mk from adding nonexistent hardware/qcom-caf/qcom
QCOM_SOONG_NAMESPACE := hardware/qcom-caf/sm8850

# Inherit from the AOSPA / ArcvelleOS configuration
TARGET_MINIMAL_GMS := true
$(call inherit-product, vendor/aospa/target/product/aospa-target.mk)

# Clear downstream QTI display flags set by device/qcom/common/common.mk
# that do not exist on mainline (no smmu_proxy_uapi_header or UBWCP).
SOONG_CONFIG_qtidisplay_drmpp := false
SOONG_CONFIG_qtidisplay_smmu_proxy := false
SOONG_CONFIG_qtidisplay_ubwcp_headers := false

# Exclude duplicate Lineage health HAL (provided by vendor/aospa/interfaces/health),
# unused CLO vendor/qcom/common display/gps-legacy modules, and camera-kernel's
# Soong header genrule (built via Kbuild TARGET_KERNEL_EXT_MODULES).
PRODUCT_SOURCE_ROOT_DIRS += \
    -hardware/lineage/interfaces/health \
    -vendor/qcom/common/vendor/adreno \
    -vendor/qcom/common/vendor/alarm \
    -vendor/qcom/common/vendor/charging \
    -vendor/qcom/common/vendor/display \
    -vendor/qcom/common/vendor/dsprpcd \
    -vendor/qcom/common/vendor/gps-legacy \
    -vendor/qcom/common/vendor/keymaster \
    -vendor/qcom/common/vendor/media \
    -vendor/qcom/common/vendor/nfc \
    -vendor/qcom/common/vendor/qseecomd \
    -vendor/qcom/common/vendor/qseecomd-legacy \
    -vendor/qcom/common/vendor/wlan \
    -vendor/qcom/common/vendor/wlan-legacy \
    -vendor/qcom/opensource/camera-kernel \
    -vendor/qcom/opensource/data-ipa-cfg-mgr \
    -vendor/qcom/opensource/data-ipa-cfg-mgr-legacy \
    -vendor/qcom/opensource/dataservices \
    -vendor/qcom/opensource/recovery-ext \
    -vendor/qcom/opensource/thermal-hal

PRODUCT_NAME := aospa_kebab_mainline
PRODUCT_DEVICE := kebab_mainline
PRODUCT_MANUFACTURER := OnePlus
PRODUCT_BRAND := OnePlus
PRODUCT_MODEL := KB2005

PRODUCT_GMS_CLIENTID_BASE := android-oneplus

# Boot animation resolution
TARGET_BOOT_ANIMATION_RES := 1080

PRODUCT_BUILD_PROP_OVERRIDES += \
    BuildDesc="OnePlus8T-user 14 UKQ1.230924.001 R.1a46c89-1_1 release-keys" \
    BuildFingerprint=OnePlus/OnePlus8T/OnePlus8T:14/UKQ1.230924.001/R.1a46c89-1_1:user/release-keys \
    DeviceName=OnePlus8T \
    DeviceProduct=OnePlus8T \
    SystemDevice=OnePlus8T \
    SystemName=OnePlus8T
