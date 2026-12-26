/*
 * SPDX-FileCopyrightText: The LineageOS Project
 * SPDX-License-Identifier: Apache-2.0
 *
 * Minimal no-op stub for libthermalclient.so required by libqti-perfd.so
 * on mainline kernels (which use the mainline thermal AIDL HAL instead of
 * downstream thermal-engine).
 */

#include <stddef.h>

extern "C" {

int thermal_client_config_query(char*, void**) { return 0; }
void thermal_client_config_cleanup(void*, unsigned int) {}
int thermal_client_config_set(void*, unsigned int) { return 0; }
int thermal_client_register_callback(char*, int (*)(int, void*, void*), void*) { return 1; }
int thermal_client_request(char*, int) { return 0; }
void thermal_client_unregister_callback(int) {}
int thermal_bandwidth_client_request(char*, int) { return 0; }
void thermal_bandwidth_client_cancel_request(char*) {}

}  // extern "C"
