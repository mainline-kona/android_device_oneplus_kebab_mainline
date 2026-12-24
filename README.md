# Android device tree for OnePlus 8T (`kebab`) running mainline kernel

Mainline-style Android 17 (LineageOS 24.0 / Neoteric OS `cnb`) device tree for
the OnePlus 8T (`kebab`, Qualcomm SM8250 / Snapdragon 865) on ACK 6.18 LTS.

## Status

| Feature | Works | Notes |
|---------|-------|-------|
| Boot | yes | Boot header v2, A/B dynamic partitions (`super`) |
| Display | yes | 120 Hz Samsung AMB655X, Mesa Turnip Vulkan 1.3 + `drm_hwcomposer-upstream` |
| Touch | yes | Synaptics S3908, screen-off gestures & 240 Hz HTPR via `vendor.lineage.touch-service.oplus` |
| Audio | yes | Mainline Audio HAL + ALSA UCM2 (`OnePlus-8T`) |
| Wi-Fi / Bluetooth | yes | `ath11k_pci` (QCA6390) via `libwifi-hal-desktop`, BT via `bdaddr` |
| Sensors | yes | Mainline Sensors HAL + `libssc` over SLPI (`hexagonrpcd-sdsp`) |
| GNSS | yes | QMI LOC over QRTR (`hardware/mainline/qcom/gnss`) |
| NFC | yes | `android.hardware.nfc2-service.nxp` |
| Vibrator | yes | AAC RichTap X-axis LRA (`AW8697`) |
| Fingerprint | yes | Goodix optical UDFPS over QTEE |
| Camera | wip | Stock CamX/CHI HIDL 2.4 over `camera-kernel` + QTI sm8850 Gralloc |
| Modem / RIL | wip | External SDX55 over PCIe/MHI (`libcuttlefish-rild` + `kona-dataconn` + `generic-ims`) |
| Security | yes | Stock Keymaster 4.1 & Gatekeeper 1.0 over `external/qcomtee` |
| Deep sleep | yes | `s2idle` (`TARGET_SUPPORTS_SUSPEND := true`) |

## Additional repositories required to build

Use the drop-in local manifest from `https://github.com/mainline-kona/manifests`
(branch `neoteric-cnb`). Key repositories:

| Path | Source |
|------|--------|
| `kernel/oneplus/sm8250` | `https://github.com/zenzer0s/mainline-kona` (branch: `android17-6.18-lts-8t`) |
| `device/oneplus/kebab_mainline-firmware` | `https://github.com/mainline-kona/android_device_oneplus_kebab_mainline-firmware` (branch: `main`) |
| `vendor/qcom/opensource/camera-kernel` | `https://github.com/mainline-kona/android_vendor_qcom_opensource_camera-kernel` (branch: `kebab-6.18`) |
| `hardware/oplus` | `https://github.com/oplus-kona/android_hardware_oplus` (branch: `neoteric-cnb`) |

## Kernel

Uses ACK `android17-6.18-lts` (`gki_defconfig` + `kebab-android.config`).
For non-ACK mainline kernels, see `device/mainline/common/docs/KERNEL_PATCHES.md`.

## Build

    source build/envsetup.sh
    lunch kebab_mainline-cp2a-userdebug
    m bootimage recoveryimage vendorimage odmimage

## Known issues

- `TARGET_INITIAL_BRINGUP := true` and `TARGET_ENABLE_SELOGGER := true` remain
  enabled during active bringup; remove them before release.
- Camera and external SDX55 cellular RIL are under active bringup (see
  [RIL_BRINGUP.md](RIL_BRINGUP.md)).
