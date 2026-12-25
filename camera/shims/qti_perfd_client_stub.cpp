/*
 * SPDX-FileCopyrightText: The LineageOS Project
 * SPDX-License-Identifier: Apache-2.0
 */

/*
 * No-op stub for libqti-perfd-client.so.
 *
 * Stock OnePlus 8T com.qti.chi.override.so dlopens libqti-perfd-client.so in
 * PerfLockManager::Create() and resolves perf_lock_acq / perf_lock_rel /
 * perf_hint. When the library is absent on mainline, m_pPerfLockManager stays
 * null and ExtensionModule::OverrideProcessRequest() dereferences it on zoom
 * (PERF_LOCK_POWER_HINT_ID_ZOOM_CHANGE), crashing camera.provider with SIGSEGV.
 */

extern "C" {

int perf_lock_acq(int handle, int /*duration*/, int /*list*/[], int /*numArgs*/) {
    return handle > 0 ? handle : 1;
}

int perf_lock_rel(int /*handle*/) {
    return 0;
}

int perf_hint(int /*hint*/, const char* /*pkg*/, int /*duration*/, int /*type*/) {
    return 1;
}

}  // extern "C"
