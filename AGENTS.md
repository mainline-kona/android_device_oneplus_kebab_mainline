# AGENTS.md - device/oneplus/kebab_mainline

Agents MUST read this file before touching this repository.

## Required reading

- Load the `android-agents` skills (`general`, `code-style`, `git-commit-style`,
  `device-tree-structure`, `device-bringup-overview`, `implementing-generic-hals`,
  `soc-qualcomm-general`).
- Follow `device/mainline/common/docs/AGENTS_FOR_BRINGUP.md` and
  `device/mainline/qcom-common/docs/README.md`.
- Keep all paths relative to the AOSP tree root. Never commit host-specific
  paths, usernames, device serials, or session handover notes (`MEMORY.md`,
  `TODO.md`).

## Device invariants and quirks

- **SoC & kernel:** Qualcomm SM8250 (`kona`) running ACK `android17-6.18-lts`
  (`kernel/oneplus/sm8250`, `gki_defconfig` + `kebab-android.config`) with
  external `vendor/qcom/opensource/camera-kernel` module (`camera.ko`).
- **Graphics:** Mesa Turnip Vulkan 1.3 + `drm_hwcomposer-upstream` + QTI
  sm8850 Gralloc (`mapper.qti`) so stock CamX (`camera.qcom.so`) and Turnip
  share QTI handles. `msm.separate_gpu_kms=1` puts display KMS on
  `/dev/dri/card2` (`vendor.hwc.drm.device=/dev/dri/card2`).
- **External SDX55 modem:** SM8250 has no internal modem; `kebab` uses an
  external flashless SDX55 over PCIe/MHI. `vendor.tqftpserv_early -i 3` must
  start before `firmware_class.path` is pointed at `/vendor/firmware_mnt/image`
  so the X55 finds instance 3 (`/vendor/rfs/mdm/mpss`). `vendor.rmtfs` is
  stopped when restarting because there is no internal modem.
- **SLPI sensors:** `hexagonrpcd-sdsp` serves `/vendor/etc/hexagonrpcd-root`
  and `/mnt/vendor/persist/sensors/registry/registry` (`system:system`).
  `kebab-pdready.sh` waits for `pd-mapper` before triggering
  `start_all_remoteproc`.
- **QTEE security:** Stock Keymaster 4.1 + Gatekeeper 1.0 + `qseecomd` over
  `external/qcomtee` and kernel `qcom_qseecom_bridge` (requires
  `PRODUCT_HIDL_ENABLED := true`).
- **Shared HALs live in `hardware/mainline/`:** Thermal
  (`hardware/mainline/common/interfaces/thermal/mainline`), Wi-Fi
  (`hardware/mainline/common/libraries/libwifi-hal-desktop`), and GNSS
  (`hardware/mainline/qcom-experimental/interfaces/gnss/kona`) are maintained in those repos, not here.
- **SELinux:** Always run
  `python3 device/mainline/common/build/tools/check_sepolicy.py device/oneplus/kebab_mainline/sepolicy`
  before committing policy changes.
