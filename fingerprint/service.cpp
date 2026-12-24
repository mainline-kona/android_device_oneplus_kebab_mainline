/*
 * SPDX-FileCopyrightText: The LineageOS Project
 *
 * SPDX-License-Identifier: Apache-2.0
 */

#include "Fingerprint.h"
#include "FingerprintConfig.h"

#include <android-base/logging.h>
#include <android/binder_manager.h>
#include <android/binder_process.h>
#include <dlfcn.h>
#include <string.h>

extern "C" __attribute__((visibility("default"))) int property_get(const char* key, char* value,
                                                                   const char* default_value) {
    if (key && value && strcmp(key, "ro.boot.vbmeta.device_state") == 0) {
        // Neoteric's init spoofs ro.boot.vbmeta.device_state=locked for Play Integrity,
        // but Goodix's TA selects gf_cali_*.so vs gf_cali_*.so.unlocked based on this
        // property and rejects calibration with caliState=0x10 if it disagrees with QTEE.
        static constexpr char kUnlocked[] = "unlocked";
        memcpy(value, kUnlocked, sizeof(kUnlocked));
        return sizeof(kUnlocked) - 1;
    }
    using PropertyGetFn = int (*)(const char*, char*, const char*);
    static PropertyGetFn real_property_get =
            reinterpret_cast<PropertyGetFn>(dlsym(RTLD_NEXT, "property_get"));
    if (real_property_get) {
        return real_property_get(key, value, default_value);
    }
    if (default_value && value) {
        strlcpy(value, default_value, 92);
        return strlen(value);
    }
    return 0;
}

using ::aidl::android::hardware::biometrics::fingerprint::Fingerprint;
using ::aidl::android::hardware::biometrics::fingerprint::FingerprintConfig;

int main() {
    ABinderProcess_setThreadPoolMaxThreadCount(0);

    std::shared_ptr<FingerprintConfig> config = std::make_shared<FingerprintConfig>();
    config->init();

    std::shared_ptr<Fingerprint> fingerprint = ndk::SharedRefBase::make<Fingerprint>(config);
    if (!fingerprint->isInitialized()) {
        LOG(ERROR) << "Fingerprint HAL failed to initialize; not registering AIDL service";
        return EXIT_FAILURE;
    }

    const std::string instance = std::string() + Fingerprint::descriptor + "/default";
    binder_status_t status =
            AServiceManager_addService(fingerprint->asBinder().get(), instance.c_str());
    CHECK(status == STATUS_OK);

    ABinderProcess_joinThreadPool();
    return EXIT_FAILURE;  // should not reach
}
