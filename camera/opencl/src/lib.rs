//
// SPDX-FileCopyrightText: The LineageOS Project
// SPDX-License-Identifier: Apache-2.0
//

//! CPU-backed OpenCL 2.0 + QCOM extension runtime (`libOpenCL.so`) for
//! Qualcomm CHI camera blobs on mainline kernels.

#![allow(
    non_camel_case_types,
    non_snake_case,
    dead_code,
    missing_docs,
    clippy::missing_safety_doc
)]

use std::collections::BTreeMap;
use std::ffi::{c_char, c_int, c_ulong, c_void, CStr, CString};
use std::ptr;
use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::thread;

// ---------------------------------------------------------------------------
// Android liblog FFI
// ---------------------------------------------------------------------------

const ANDROID_LOG_DEBUG: c_int = 3;
const ANDROID_LOG_WARN: c_int = 5;
const ANDROID_LOG_ERROR: c_int = 6;
const LOG_TAG: &[u8] = b"ClCpu\0";

extern "C" {
    fn __android_log_write(prio: c_int, tag: *const c_char, text: *const c_char) -> c_int;
    fn lseek(fd: c_int, offset: i64, whence: c_int) -> i64;
    fn mmap(
        addr: *mut c_void,
        length: usize,
        prot: c_int,
        flags: c_int,
        fd: c_int,
        offset: i64,
    ) -> *mut c_void;
    fn munmap(addr: *mut c_void, length: usize) -> c_int;
    fn posix_memalign(memptr: *mut *mut c_void, alignment: usize, size: usize) -> c_int;
    fn free(ptr: *mut c_void);
}

const SEEK_END: c_int = 2;
const PROT_READ: c_int = 1;
const PROT_WRITE: c_int = 2;
const MAP_SHARED: c_int = 1;
const MAP_FAILED: *mut c_void = !0usize as *mut c_void;

fn log_msg(prio: c_int, msg: &str) {
    if let Ok(cmsg) = CString::new(msg) {
        // SAFETY: LOG_TAG is a static NUL-terminated string and cmsg is a valid CString.
        unsafe {
            __android_log_write(prio, LOG_TAG.as_ptr().cast::<c_char>(), cmsg.as_ptr());
        }
    }
}

macro_rules! alogd {
    ($($arg:tt)*) => {
        log_msg(ANDROID_LOG_DEBUG, &format!($($arg)*))
    };
}

macro_rules! alogw {
    ($($arg:tt)*) => {
        log_msg(ANDROID_LOG_WARN, &format!($($arg)*))
    };
}

macro_rules! aloge {
    ($($arg:tt)*) => {
        log_msg(ANDROID_LOG_ERROR, &format!($($arg)*))
    };
}

// ---------------------------------------------------------------------------
// OpenCL 2.0 + QCOM extension constants & ABI types
// ---------------------------------------------------------------------------

type cl_int = i32;
type cl_uint = u32;
type cl_ulong = u64;
type cl_bool = cl_uint;
type cl_bitfield = cl_ulong;
type cl_device_type = cl_bitfield;
type cl_device_info = cl_uint;
type cl_device_svm_capabilities = cl_bitfield;
type cl_context_properties = isize;
type cl_command_queue_properties = cl_bitfield;
type cl_mem_flags = cl_bitfield;
type cl_svm_mem_flags = cl_bitfield;
type cl_map_flags = cl_bitfield;
type cl_channel_order = cl_uint;
type cl_channel_type = cl_uint;
type cl_mem_object_type = cl_uint;
type cl_addressing_mode = cl_uint;
type cl_filter_mode = cl_uint;
type cl_program_info = cl_uint;
type cl_program_build_info = cl_uint;
type cl_build_status = cl_int;
type cl_profiling_info = cl_uint;

const CL_SUCCESS: cl_int = 0;
const CL_DEVICE_NOT_FOUND: cl_int = -1;
const CL_INVALID_VALUE: cl_int = -30;
const CL_INVALID_CONTEXT: cl_int = -34;
const CL_INVALID_COMMAND_QUEUE: cl_int = -36;
const CL_INVALID_MEM_OBJECT: cl_int = -38;
const CL_INVALID_SAMPLER: cl_int = -41;
const CL_INVALID_PROGRAM: cl_int = -44;
const CL_INVALID_KERNEL: cl_int = -48;
const CL_INVALID_EVENT: cl_int = -58;

const CL_TRUE: cl_bool = 1;
const CL_BUILD_SUCCESS: cl_build_status = 0;

const CL_DEVICE_TYPE_DEFAULT: cl_device_type = 1 << 0;
const CL_DEVICE_TYPE_GPU: cl_device_type = 1 << 2;

const CL_DEVICE_TYPE: cl_device_info = 0x1000;
const CL_DEVICE_MAX_COMPUTE_UNITS: cl_device_info = 0x1002;
const CL_DEVICE_MAX_WORK_GROUP_SIZE: cl_device_info = 0x1004;
const CL_DEVICE_MAX_MEM_ALLOC_SIZE: cl_device_info = 0x1010;
const CL_DEVICE_IMAGE_SUPPORT: cl_device_info = 0x1016;
const CL_DEVICE_IMAGE2D_MAX_WIDTH: cl_device_info = 0x1011;
const CL_DEVICE_IMAGE2D_MAX_HEIGHT: cl_device_info = 0x1012;
const CL_DEVICE_GLOBAL_MEM_SIZE: cl_device_info = 0x101F;
const CL_DEVICE_AVAILABLE: cl_device_info = 0x1027;
const CL_DEVICE_COMPILER_AVAILABLE: cl_device_info = 0x1028;
const CL_DEVICE_NAME: cl_device_info = 0x102B;
const CL_DEVICE_VENDOR: cl_device_info = 0x102C;
const CL_DRIVER_VERSION: cl_device_info = 0x102D;
const CL_DEVICE_VERSION: cl_device_info = 0x102F;
const CL_DEVICE_EXTENSIONS: cl_device_info = 0x1030;
const CL_DEVICE_OPENCL_C_VERSION: cl_device_info = 0x103D;
const CL_DEVICE_SVM_CAPABILITIES: cl_device_info = 0x1053;
const CL_DEVICE_EXT_MEM_PADDING_IN_BYTES_QCOM: cl_device_info = 0x40A0;
const CL_DEVICE_PAGE_SIZE_QCOM: cl_device_info = 0x40A1;

const CL_DEVICE_SVM_COARSE_GRAIN_BUFFER: cl_device_svm_capabilities = 1 << 0;
const CL_DEVICE_SVM_FINE_GRAIN_BUFFER: cl_device_svm_capabilities = 1 << 1;

const CL_MEM_COPY_HOST_PTR: cl_mem_flags = 1 << 5;
const CL_MEM_EXT_HOST_PTR_QCOM: cl_mem_flags = 1 << 29;
const CL_MEM_ION_HOST_PTR_QCOM: cl_uint = 0x40A8;
const CL_MEM_OBJECT_IMAGE2D: cl_mem_object_type = 0x10F1;

const CL_PROGRAM_NUM_DEVICES: cl_program_info = 0x1162;
const CL_PROGRAM_DEVICES: cl_program_info = 0x1163;
const CL_PROGRAM_SOURCE: cl_program_info = 0x1164;
const CL_PROGRAM_BINARY_SIZES: cl_program_info = 0x1165;
const CL_PROGRAM_BINARIES: cl_program_info = 0x1166;
const CL_PROGRAM_BUILD_STATUS: cl_program_build_info = 0x1181;

const CL_R: cl_channel_order = 0x10B0;
const CL_A: cl_channel_order = 0x10B1;
const CL_RG: cl_channel_order = 0x10B2;
const CL_RA: cl_channel_order = 0x10B3;
const CL_RGB: cl_channel_order = 0x10B4;
const CL_RGBA: cl_channel_order = 0x10B5;
const CL_BGRA: cl_channel_order = 0x10B6;
const CL_ARGB: cl_channel_order = 0x10B7;
const CL_INTENSITY: cl_channel_order = 0x10B8;
const CL_LUMINANCE: cl_channel_order = 0x10B9;

const CL_QCOM_NV12: cl_channel_order = 0x4133;
const CL_QCOM_NV12_Y: cl_channel_order = 0x4134;
const CL_QCOM_NV12_UV: cl_channel_order = 0x4135;
const CL_QCOM_P010: cl_channel_order = 0x413C;
const CL_QCOM_P010_Y: cl_channel_order = 0x413D;
const CL_QCOM_P010_UV: cl_channel_order = 0x413E;

const CL_SNORM_INT8: cl_channel_type = 0x10D0;
const CL_SNORM_INT16: cl_channel_type = 0x10D1;
const CL_UNORM_INT8: cl_channel_type = 0x10D2;
const CL_UNORM_INT16: cl_channel_type = 0x10D3;
const CL_SIGNED_INT8: cl_channel_type = 0x10D7;
const CL_SIGNED_INT16: cl_channel_type = 0x10D8;
const CL_SIGNED_INT32: cl_channel_type = 0x10D9;
const CL_UNSIGNED_INT8: cl_channel_type = 0x10DA;
const CL_UNSIGNED_INT16: cl_channel_type = 0x10DB;
const CL_UNSIGNED_INT32: cl_channel_type = 0x10DC;
const CL_HALF_FLOAT: cl_channel_type = 0x10DD;
const CL_FLOAT: cl_channel_type = 0x10DE;
const CL_QCOM_UNORM_INT10: cl_channel_type = 0x415D;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct cl_image_format {
    pub image_channel_order: cl_channel_order,
    pub image_channel_data_type: cl_channel_type,
}

#[repr(C)]
pub struct cl_image_desc {
    pub image_type: cl_mem_object_type,
    pub image_width: usize,
    pub image_height: usize,
    pub image_depth: usize,
    pub image_array_size: usize,
    pub image_row_pitch: usize,
    pub image_slice_pitch: usize,
    pub num_mip_levels: cl_uint,
    pub num_samples: cl_uint,
    pub mem_object: *mut _cl_mem,
}

#[repr(C)]
struct cl_mem_ext_host_ptr {
    allocation_type: cl_uint,
    host_cache_policy: cl_uint,
}

#[repr(C)]
struct cl_mem_ion_host_ptr {
    ext_host_ptr: cl_mem_ext_host_ptr,
    ion_filedesc: c_int,
    ion_hostptr: *mut c_void,
}

#[repr(C)]
pub struct _cl_platform_id {
    _unused: u8,
}

#[repr(C)]
pub struct _cl_device_id {
    _unused: u8,
}

pub struct _cl_context {
    refs: AtomicI32,
}

pub struct _cl_command_queue {
    refs: AtomicI32,
}

pub struct _cl_sampler {
    refs: AtomicI32,
    normalized: cl_bool,
    addressing: cl_addressing_mode,
}

pub struct _cl_event {
    refs: AtomicI32,
}

pub struct _cl_mem {
    refs: AtomicI32,
    image: bool,
    base: *mut u8,
    size: usize,
    extent: usize,
    mapping: *mut c_void,
    mapping_size: usize,
    owned: Vec<u8>,
    parent: *mut _cl_mem,
    format: cl_image_format,
    width: usize,
    height: usize,
    slice_height: usize,
    row_pitch: usize,
    channels: usize,
    channel_bytes: usize,
}

pub struct _cl_program {
    refs: AtomicI32,
    source: Vec<u8>,
}

pub struct _cl_kernel {
    refs: AtomicI32,
    name: String,
    args: BTreeMap<cl_uint, Vec<u8>>,
}

static mut G_PLATFORM: _cl_platform_id = _cl_platform_id { _unused: 0 };
static mut G_DEVICE: _cl_device_id = _cl_device_id { _unused: 0 };

// ---------------------------------------------------------------------------
// Persistent worker thread pool (avoids per-kernel pthread_create overhead)
// ---------------------------------------------------------------------------

struct Job {
    generation: usize,
    func: Option<fn(*const c_void, usize, usize)>,
    ctx: usize,
    height: usize,
    num_chunks: usize,
}

struct ThreadPool {
    num_workers: usize,
    state: Mutex<Job>,
    cv: Condvar,
    done_count: AtomicUsize,
    done_lock: Mutex<()>,
    done_cv: Condvar,
}

impl ThreadPool {
    fn global() -> &'static ThreadPool {
        static POOL: OnceLock<ThreadPool> = OnceLock::new();
        POOL.get_or_init(|| {
            // 3 workers + caller = up to 4 threads (fits SM8250's 3 BIG + 1 PRIME cores
            // without spilling a band onto slower LITTLE cores).
            let cpus = thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4);
            let num_workers = cpus.clamp(1, 4) - 1;
            // Workers are spawned lazily in ensure_started() so they can borrow
            // the OnceLock'd &'static ThreadPool.
            ThreadPool {
                num_workers,
                state: Mutex::new(Job {
                    generation: 0,
                    func: None,
                    ctx: 0,
                    height: 0,
                    num_chunks: 1,
                }),
                cv: Condvar::new(),
                done_count: AtomicUsize::new(0),
                done_lock: Mutex::new(()),
                done_cv: Condvar::new(),
            }
        })
    }

    fn ensure_started(&'static self) {
        static STARTED: OnceLock<()> = OnceLock::new();
        STARTED.get_or_init(|| {
            for worker_id in 0..self.num_workers {
                let pool = self;
                let _ = thread::Builder::new()
                    .name(format!("clcpu-w{}", worker_id))
                    .spawn(move || {
                        let mut last_gen = 0usize;
                        loop {
                            let (func, ctx, y0, y1) = {
                                let mut guard =
                                    pool.state.lock().unwrap_or_else(|e| e.into_inner());
                                while guard.generation == last_gen {
                                    guard = pool.cv.wait(guard).unwrap_or_else(|e| e.into_inner());
                                }
                                last_gen = guard.generation;
                                let band = worker_id + 1;
                                let y0 = (guard.height * band) / guard.num_chunks;
                                let y1 = (guard.height * (band + 1)) / guard.num_chunks;
                                (guard.func, guard.ctx, y0, y1)
                            };
                            if let Some(f) = func {
                                if y0 < y1 {
                                    f(ctx as *const c_void, y0, y1);
                                }
                            }
                            if pool.done_count.fetch_add(1, Ordering::AcqRel) + 1
                                == pool.num_workers
                            {
                                let _g = pool.done_lock.lock().unwrap_or_else(|e| e.into_inner());
                                pool.done_cv.notify_one();
                            }
                        }
                    });
            }
        });
    }

    fn run_bands<F: Fn(usize, usize) + Sync>(&'static self, width: usize, height: usize, f: &F) {
        if height == 0 || width == 0 {
            return;
        }
        // Run small dispatches (e.g. 90x68, 45x34) inline to avoid wakeup latency.
        if self.num_workers == 0 || height < 64 || width.saturating_mul(height) < 16384 {
            f(0, height);
            return;
        }

        // Serialize concurrent clEnqueueNDRangeKernel callers through a dispatch lock.
        static DISPATCH_LOCK: Mutex<()> = Mutex::new(());
        let _dispatch_guard = DISPATCH_LOCK.lock().unwrap_or_else(|e| e.into_inner());

        self.ensure_started();

        fn trampoline<F: Fn(usize, usize) + Sync>(ctx: *const c_void, y0: usize, y1: usize) {
            // SAFETY: ctx points to `f` on the caller's stack, which remains live until
            // all worker threads complete and signal done_cv below.
            let func = unsafe { &*(ctx as *const F) };
            func(y0, y1);
        }

        let num_chunks = self.num_workers + 1;
        self.done_count.store(0, Ordering::Release);
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.func = Some(trampoline::<F>);
            guard.ctx = (f as *const F) as usize;
            guard.height = height;
            guard.num_chunks = num_chunks;
            guard.generation = guard.generation.wrapping_add(1);
            self.cv.notify_all();
        }

        // Caller executes band 0 directly.
        let y1 = height / num_chunks;
        if y1 > 0 {
            f(0, y1);
        }

        // Wait for all worker bands to finish before `f` goes out of scope.
        if self.done_count.load(Ordering::Acquire) < self.num_workers {
            let mut g = self.done_lock.lock().unwrap_or_else(|e| e.into_inner());
            while self.done_count.load(Ordering::Acquire) < self.num_workers {
                g = self.done_cv.wait(g).unwrap_or_else(|e| e.into_inner());
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn channel_count(order: cl_channel_order) -> usize {
    match order {
        CL_R | CL_A | CL_INTENSITY | CL_LUMINANCE | CL_QCOM_NV12 | CL_QCOM_NV12_Y
        | CL_QCOM_P010 | CL_QCOM_P010_Y => 1,
        CL_RG | CL_RA | CL_QCOM_NV12_UV | CL_QCOM_P010_UV => 2,
        CL_RGB => 3,
        CL_RGBA | CL_BGRA | CL_ARGB => 4,
        _ => {
            alogw!("Unknown channel order 0x{:x}", order);
            1
        }
    }
}

fn channel_size(dtype: cl_channel_type) -> usize {
    match dtype {
        CL_UNORM_INT8 | CL_SNORM_INT8 | CL_SIGNED_INT8 | CL_UNSIGNED_INT8 => 1,
        CL_UNORM_INT16 | CL_SNORM_INT16 | CL_SIGNED_INT16 | CL_UNSIGNED_INT16 | CL_HALF_FLOAT
        | CL_QCOM_UNORM_INT10 => 2,
        CL_FLOAT | CL_SIGNED_INT32 | CL_UNSIGNED_INT32 => 4,
        _ => {
            alogw!("Unknown channel type 0x{:x}", dtype);
            1
        }
    }
}

fn return_info(data: &[u8], value_size: usize, value: *mut c_void, size_ret: *mut usize) -> cl_int {
    if !value.is_null() {
        if value_size < data.len() {
            return CL_INVALID_VALUE;
        }
        // SAFETY: Caller guarantees `value` points to at least `value_size >= data.len()` bytes.
        unsafe {
            ptr::copy_nonoverlapping(data.as_ptr(), value.cast::<u8>(), data.len());
        }
    }
    if !size_ret.is_null() {
        // SAFETY: Caller provided a non-null output pointer for size_ret.
        unsafe {
            *size_ret = data.len();
        }
    }
    CL_SUCCESS
}

fn return_val<T: Copy>(
    v: T,
    value_size: usize,
    value: *mut c_void,
    size_ret: *mut usize,
) -> cl_int {
    let bytes = std::mem::size_of::<T>();
    if !value.is_null() {
        if value_size < bytes {
            return CL_INVALID_VALUE;
        }
        // SAFETY: Caller guarantees `value` is writable for `value_size >= bytes` bytes.
        unsafe {
            ptr::copy_nonoverlapping((&v as *const T).cast::<u8>(), value.cast::<u8>(), bytes);
        }
    }
    if !size_ret.is_null() {
        // SAFETY: Caller provided a non-null size_ret pointer.
        unsafe {
            *size_ret = bytes;
        }
    }
    CL_SUCCESS
}

fn resolve_host_ptr(
    flags: cl_mem_flags,
    host_ptr: *mut c_void,
    size: usize,
    mem: &mut _cl_mem,
) -> *mut u8 {
    if host_ptr.is_null() {
        return ptr::null_mut();
    }
    if (flags & CL_MEM_EXT_HOST_PTR_QCOM) == 0 {
        return host_ptr.cast::<u8>();
    }
    // SAFETY: CL_MEM_EXT_HOST_PTR_QCOM guarantees host_ptr points to cl_mem_ext_host_ptr.
    let ext = unsafe { &*host_ptr.cast::<cl_mem_ext_host_ptr>() };
    if ext.allocation_type == CL_MEM_ION_HOST_PTR_QCOM {
        // SAFETY: allocation_type == CL_MEM_ION_HOST_PTR_QCOM guarantees cl_mem_ion_host_ptr.
        let ion = unsafe { &*host_ptr.cast::<cl_mem_ion_host_ptr>() };
        // SAFETY: lseek on an ION/dma-buf fd to query its byte length is safe.
        let buf_size = unsafe { lseek(ion.ion_filedesc, 0, SEEK_END) };
        if buf_size > 0 {
            mem.extent = size.max(buf_size as usize);
        }
        let map_size = size.max(mem.extent);
        // SAFETY: Mapping the caller's dma-buf fd with READ|WRITE shared permissions.
        let map = unsafe {
            mmap(
                ptr::null_mut(),
                map_size,
                PROT_READ | PROT_WRITE,
                MAP_SHARED,
                ion.ion_filedesc,
                0,
            )
        };
        if map == MAP_FAILED {
            aloge!("Failed to map fd {} ({} bytes)", ion.ion_filedesc, map_size);
            return ptr::null_mut();
        }
        mem.mapping = map;
        mem.mapping_size = map_size;
        return map.cast::<u8>();
    }
    aloge!("Unsupported ext host ptr type 0x{:x}", ext.allocation_type);
    ptr::null_mut()
}

// ---------------------------------------------------------------------------
// Kernel argument extraction & pixel kernels
// ---------------------------------------------------------------------------

fn arg_bytes(k: &_cl_kernel, idx: cl_uint) -> Option<&[u8]> {
    k.args.get(&idx).map(|v| v.as_slice())
}

fn arg_as<T: Copy + Default>(k: &_cl_kernel, idx: cl_uint) -> T {
    let mut out = T::default();
    if let Some(src) = arg_bytes(k, idx) {
        let n = src.len().min(std::mem::size_of::<T>());
        // SAFETY: out is a valid stack T and n <= size_of::<T>().
        unsafe {
            ptr::copy_nonoverlapping(src.as_ptr(), (&mut out as *mut T).cast::<u8>(), n);
        }
    }
    out
}

fn arg_mem(k: &_cl_kernel, idx: cl_uint) -> *mut _cl_mem {
    arg_as::<usize>(k, idx) as *mut _cl_mem
}

#[derive(Clone, Copy)]
struct ImgView {
    base: usize,
    size: usize,
    width: usize,
    height: usize,
    row_pitch: usize,
    channels: usize,
    channel_bytes: usize,
}

impl ImgView {
    fn from_ptr(p: *mut _cl_mem) -> Option<Self> {
        if p.is_null() {
            return None;
        }
        // SAFETY: p is a valid live cl_mem passed via clSetKernelArg.
        let m = unsafe { &*p };
        if m.base.is_null() {
            return None;
        }
        Some(Self {
            base: m.base as usize,
            size: m.size,
            width: m.width,
            height: m.height,
            row_pitch: m.row_pitch,
            channels: m.channels,
            channel_bytes: m.channel_bytes,
        })
    }

    #[inline(always)]
    fn ptr_at(&self, x: usize, y: usize) -> *mut u8 {
        let off = y * self.row_pitch + x * self.channels * self.channel_bytes;
        (self.base + off) as *mut u8
    }

    #[inline(always)]
    fn row_ptr(&self, y: usize) -> *mut u8 {
        (self.base + y * self.row_pitch) as *mut u8
    }
}

#[inline(always)]
fn copy_pixel(
    dst: &ImgView,
    dx: usize,
    dy: usize,
    src: &ImgView,
    sx: usize,
    sy: usize,
    swap: bool,
) {
    let cb = dst.channel_bytes;
    let bytes = dst.channels * cb;
    let d = dst.ptr_at(dx, dy);
    let s = src.ptr_at(sx, sy);
    // SAFETY: Callers bounds-check dx < dst.width, dy < dst.height, sx < src.width, sy < src.height.
    unsafe {
        if swap && dst.channels >= 2 {
            ptr::copy_nonoverlapping(s.add(cb), d, cb);
            ptr::copy_nonoverlapping(s, d.add(cb), cb);
            if bytes > 2 * cb {
                ptr::copy_nonoverlapping(s.add(2 * cb), d.add(2 * cb), bytes - 2 * cb);
            }
        } else {
            ptr::copy_nonoverlapping(s, d, bytes);
        }
    }
}

#[inline(always)]
fn clamp_idx(v: isize, lo: isize, hi: isize) -> usize {
    v.clamp(lo, hi) as usize
}

#[derive(Clone, Copy)]
struct BoxFilterParams {
    gw: usize,
    bw: f32,
    bh: f32,
    scale_x: f32,
    scale_y: f32,
    crop_x: i32,
    crop_y: i32,
    y_max: f32,
    swap: bool,
}

/// Fast integer box filter for a contiguous band of output rows `[y0, y1)`.
fn box_filter_band(dst: ImgView, src: ImgView, p: &BoxFilterParams, y0: usize, y1: usize) {
    let gw = p.gw;
    let bw = p.bw;
    let bh = p.bh;
    let scale_x = p.scale_x;
    let scale_y = p.scale_y;
    let crop_x = p.crop_x;
    let crop_y = p.crop_y;
    let y_max = p.y_max;
    let swap = p.swap;
    let x_end = gw.min(dst.width);
    let y_end = y1.min(dst.height);
    if x_end == 0 || y0 >= y_end || src.width == 0 || src.height == 0 {
        return;
    }

    let half_bw = bw * 0.5;
    let half_bh = bh * 0.5;
    let max_sx = (src.width as isize) - 1;
    let max_sy = (src.height as isize) - 1;
    let src_w_i = src.width as isize;
    let src_h_i = src.height as isize;
    let ch = dst.channels.min(src.channels).min(4);

    // Precompute [x0, x1) per output x once for the whole band.
    let mut x_ranges = Vec::with_capacity(x_end);
    for x in 0..x_end {
        let cx = (x as f32 + 0.5) * scale_x + crop_x as f32;
        let sx0 = clamp_idx((cx - half_bw).round() as isize, 0, max_sx);
        let sx1 = clamp_idx(
            ((cx + half_bw).round() as isize).max(sx0 as isize + 1),
            1,
            src_w_i,
        );
        x_ranges.push((sx0, sx1));
    }

    match (src.channel_bytes, dst.channel_bytes, ch) {
        // Fast path: 16-bit 1-channel (P010 Y)
        (2, 2, 1) => {
            for y in y0..y_end {
                let cy = ((y as f32 + 0.5) * scale_y + crop_y as f32).min(y_max);
                let sy0 = clamp_idx((cy - half_bh).round() as isize, 0, max_sy);
                let sy1 = clamp_idx(
                    ((cy + half_bh).round() as isize).max(sy0 as isize + 1),
                    1,
                    src_h_i,
                );
                let dy_count = (sy1 - sy0) as u32;
                let dst_row = dst.row_ptr(y).cast::<u16>();
                for (x, &(sx0, sx1)) in x_ranges.iter().enumerate() {
                    let count = dy_count * (sx1 - sx0) as u32;
                    let mut sum = 0u32;
                    for sy in sy0..sy1 {
                        let srow = src.row_ptr(sy).cast::<u16>();
                        for sx in sx0..sx1 {
                            // SAFETY: sy < src.height and sx < src.width; row_pitch is 2-byte aligned.
                            sum += unsafe { ptr::read_unaligned(srow.add(sx)) } as u32;
                        }
                    }
                    let val = ((sum + (count >> 1)) / count).min(65535) as u16;
                    // SAFETY: y < dst.height and x < dst.width.
                    unsafe {
                        ptr::write_unaligned(dst_row.add(x), val);
                    }
                }
            }
        }
        // Fast path: 16-bit 2-channel (P010 UV)
        (2, 2, 2) => {
            let (c0, c1) = if swap {
                (1usize, 0usize)
            } else {
                (0usize, 1usize)
            };
            for y in y0..y_end {
                let cy = ((y as f32 + 0.5) * scale_y + crop_y as f32).min(y_max);
                let sy0 = clamp_idx((cy - half_bh).round() as isize, 0, max_sy);
                let sy1 = clamp_idx(
                    ((cy + half_bh).round() as isize).max(sy0 as isize + 1),
                    1,
                    src_h_i,
                );
                let dy_count = (sy1 - sy0) as u32;
                let dst_row = dst.row_ptr(y).cast::<u16>();
                for (x, &(sx0, sx1)) in x_ranges.iter().enumerate() {
                    let count = dy_count * (sx1 - sx0) as u32;
                    let mut sum0 = 0u32;
                    let mut sum1 = 0u32;
                    for sy in sy0..sy1 {
                        let srow = src.row_ptr(sy).cast::<u16>();
                        for sx in sx0..sx1 {
                            let idx = sx * 2;
                            // SAFETY: sy < src.height and sx < src.width (2 u16 channels per pixel).
                            unsafe {
                                sum0 += ptr::read_unaligned(srow.add(idx)) as u32;
                                sum1 += ptr::read_unaligned(srow.add(idx + 1)) as u32;
                            }
                        }
                    }
                    let v = [
                        ((sum0 + (count >> 1)) / count).min(65535) as u16,
                        ((sum1 + (count >> 1)) / count).min(65535) as u16,
                    ];
                    let didx = x * 2;
                    // SAFETY: y < dst.height and x < dst.width (2 u16 channels per pixel).
                    unsafe {
                        ptr::write_unaligned(dst_row.add(didx), v[c0]);
                        ptr::write_unaligned(dst_row.add(didx + 1), v[c1]);
                    }
                }
            }
        }
        // Fast path: 8-bit 1-channel (NV12 Y)
        (1, 1, 1) => {
            for y in y0..y_end {
                let cy = ((y as f32 + 0.5) * scale_y + crop_y as f32).min(y_max);
                let sy0 = clamp_idx((cy - half_bh).round() as isize, 0, max_sy);
                let sy1 = clamp_idx(
                    ((cy + half_bh).round() as isize).max(sy0 as isize + 1),
                    1,
                    src_h_i,
                );
                let dy_count = (sy1 - sy0) as u32;
                let dst_row = dst.row_ptr(y);
                for (x, &(sx0, sx1)) in x_ranges.iter().enumerate() {
                    let count = dy_count * (sx1 - sx0) as u32;
                    let mut sum = 0u32;
                    for sy in sy0..sy1 {
                        let srow = src.row_ptr(sy);
                        for sx in sx0..sx1 {
                            // SAFETY: sy < src.height and sx < src.width.
                            sum += unsafe { *srow.add(sx) } as u32;
                        }
                    }
                    let val = ((sum + (count >> 1)) / count).min(255) as u8;
                    // SAFETY: y < dst.height and x < dst.width.
                    unsafe {
                        *dst_row.add(x) = val;
                    }
                }
            }
        }
        // Fast path: 8-bit 2-channel (NV12 UV)
        (1, 1, 2) => {
            let (c0, c1) = if swap {
                (1usize, 0usize)
            } else {
                (0usize, 1usize)
            };
            for y in y0..y_end {
                let cy = ((y as f32 + 0.5) * scale_y + crop_y as f32).min(y_max);
                let sy0 = clamp_idx((cy - half_bh).round() as isize, 0, max_sy);
                let sy1 = clamp_idx(
                    ((cy + half_bh).round() as isize).max(sy0 as isize + 1),
                    1,
                    src_h_i,
                );
                let dy_count = (sy1 - sy0) as u32;
                let dst_row = dst.row_ptr(y);
                for (x, &(sx0, sx1)) in x_ranges.iter().enumerate() {
                    let count = dy_count * (sx1 - sx0) as u32;
                    let mut sum0 = 0u32;
                    let mut sum1 = 0u32;
                    for sy in sy0..sy1 {
                        let srow = src.row_ptr(sy);
                        for sx in sx0..sx1 {
                            let idx = sx * 2;
                            // SAFETY: sy < src.height and sx < src.width (2 u8 channels).
                            unsafe {
                                sum0 += *srow.add(idx) as u32;
                                sum1 += *srow.add(idx + 1) as u32;
                            }
                        }
                    }
                    let v = [
                        ((sum0 + (count >> 1)) / count).min(255) as u8,
                        ((sum1 + (count >> 1)) / count).min(255) as u8,
                    ];
                    let didx = x * 2;
                    // SAFETY: y < dst.height and x < dst.width (2 u8 channels).
                    unsafe {
                        *dst_row.add(didx) = v[c0];
                        *dst_row.add(didx + 1) = v[c1];
                    }
                }
            }
        }
        // Generic fallback for any other channel count / float format.
        _ => {
            for y in y0..y_end {
                let cy = ((y as f32 + 0.5) * scale_y + crop_y as f32).min(y_max);
                let sy0 = clamp_idx((cy - half_bh).round() as isize, 0, max_sy);
                let sy1 = clamp_idx(
                    ((cy + half_bh).round() as isize).max(sy0 as isize + 1),
                    1,
                    src_h_i,
                );
                let dy_count = (sy1 - sy0) as f64;
                for (x, &(sx0, sx1)) in x_ranges.iter().enumerate() {
                    let count = dy_count * (sx1 - sx0) as f64;
                    let mut sum = [0.0f64; 4];
                    for sy in sy0..sy1 {
                        for sx in sx0..sx1 {
                            let p = src.ptr_at(sx, sy);
                            for (c, s) in sum.iter_mut().enumerate().take(ch) {
                                // SAFETY: sx < src.width, sy < src.height, c < src.channels.
                                *s += unsafe {
                                    let cp = p.add(c * src.channel_bytes);
                                    match src.channel_bytes {
                                        1 => *cp as f64,
                                        2 => ptr::read_unaligned(cp.cast::<u16>()) as f64,
                                        _ => ptr::read_unaligned(cp.cast::<f32>()) as f64,
                                    }
                                };
                            }
                        }
                    }
                    let dp = dst.ptr_at(x, y);
                    for c in 0..ch {
                        let sc = if swap && c < 2 { 1 - c } else { c };
                        let v = sum[sc] / count;
                        // SAFETY: x < dst.width, y < dst.height, c < dst.channels.
                        unsafe {
                            let cp = dp.add(c * dst.channel_bytes);
                            match dst.channel_bytes {
                                1 => *cp = v.round().clamp(0.0, 255.0) as u8,
                                2 => {
                                    let w = v.round().clamp(0.0, 65535.0) as u16;
                                    ptr::write_unaligned(cp.cast::<u16>(), w);
                                }
                                _ => ptr::write_unaligned(cp.cast::<f32>(), v as f32),
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Fast 4x4 box downscale (`ds4_single_plane`) with exact integer arithmetic.
fn ds4_band(dst: ImgView, src: ImgView, gw: usize, y0: usize, y1: usize, y_max: f32) {
    let x_end = gw.min(dst.width);
    let y_end = y1.min(dst.height);
    if x_end == 0 || y0 >= y_end || src.width == 0 || src.height == 0 {
        return;
    }

    // Specialized interior fast path for 16-bit 1-channel P010 Y (the hot SAT path).
    if src.channel_bytes == 2 && dst.channel_bytes == 2 && src.channels == 1 && dst.channels == 1 {
        let fast_x = x_end.min(src.width / 4);
        let max_sy = (src.height as isize) - 1;
        let src_h_i = src.height as isize;
        let max_sx = (src.width as isize) - 1;
        let src_w_i = src.width as isize;

        for y in y0..y_end {
            let cy = (y as f32 * 4.0 + 2.0).min(y_max);
            let sy0 = clamp_idx((cy - 2.0).round() as isize, 0, max_sy);
            let sy1 = clamp_idx(
                ((cy + 2.0).round() as isize).max(sy0 as isize + 1),
                1,
                src_h_i,
            );
            let dst_row = dst.row_ptr(y).cast::<u16>();

            if sy1 - sy0 == 4 {
                let r0 = src.row_ptr(sy0).cast::<u16>();
                let r1 = src.row_ptr(sy0 + 1).cast::<u16>();
                let r2 = src.row_ptr(sy0 + 2).cast::<u16>();
                let r3 = src.row_ptr(sy0 + 3).cast::<u16>();
                let mut x = 0usize;
                #[cfg(target_arch = "aarch64")]
                {
                    use std::arch::aarch64::{
                        vaddq_u32, vld1q_u16, vpaddlq_u16, vpaddq_u32, vrshrn_n_u32, vst1_u16,
                    };
                    let vec_end = fast_x & !3;
                    while x < vec_end {
                        let sx = x * 4;
                        // SAFETY: sy0 + 3 < src.height, sx + 15 < src.width, x + 3 < dst.width.
                        unsafe {
                            let s0 = vaddq_u32(
                                vaddq_u32(
                                    vpaddlq_u16(vld1q_u16(r0.add(sx))),
                                    vpaddlq_u16(vld1q_u16(r1.add(sx))),
                                ),
                                vaddq_u32(
                                    vpaddlq_u16(vld1q_u16(r2.add(sx))),
                                    vpaddlq_u16(vld1q_u16(r3.add(sx))),
                                ),
                            );
                            let s1 = vaddq_u32(
                                vaddq_u32(
                                    vpaddlq_u16(vld1q_u16(r0.add(sx + 8))),
                                    vpaddlq_u16(vld1q_u16(r1.add(sx + 8))),
                                ),
                                vaddq_u32(
                                    vpaddlq_u16(vld1q_u16(r2.add(sx + 8))),
                                    vpaddlq_u16(vld1q_u16(r3.add(sx + 8))),
                                ),
                            );
                            let sums = vpaddq_u32(s0, s1);
                            vst1_u16(dst_row.add(x), vrshrn_n_u32::<4>(sums));
                        }
                        x += 4;
                    }
                }
                while x < fast_x {
                    let sx = x * 4;
                    // SAFETY: sy0 + 3 < src.height and sx + 3 < src.width.
                    let sum = unsafe {
                        ptr::read_unaligned(r0.add(sx)) as u32
                            + ptr::read_unaligned(r0.add(sx + 1)) as u32
                            + ptr::read_unaligned(r0.add(sx + 2)) as u32
                            + ptr::read_unaligned(r0.add(sx + 3)) as u32
                            + ptr::read_unaligned(r1.add(sx)) as u32
                            + ptr::read_unaligned(r1.add(sx + 1)) as u32
                            + ptr::read_unaligned(r1.add(sx + 2)) as u32
                            + ptr::read_unaligned(r1.add(sx + 3)) as u32
                            + ptr::read_unaligned(r2.add(sx)) as u32
                            + ptr::read_unaligned(r2.add(sx + 1)) as u32
                            + ptr::read_unaligned(r2.add(sx + 2)) as u32
                            + ptr::read_unaligned(r2.add(sx + 3)) as u32
                            + ptr::read_unaligned(r3.add(sx)) as u32
                            + ptr::read_unaligned(r3.add(sx + 1)) as u32
                            + ptr::read_unaligned(r3.add(sx + 2)) as u32
                            + ptr::read_unaligned(r3.add(sx + 3)) as u32
                    };
                    // SAFETY: y < dst.height and x < dst.width.
                    unsafe {
                        ptr::write_unaligned(dst_row.add(x), ((sum + 8) >> 4) as u16);
                    }
                    x += 1;
                }
                for x in fast_x..x_end {
                    let sx0 = clamp_idx(x as isize * 4, 0, max_sx);
                    let sx1 = clamp_idx((x as isize * 4 + 4).max(sx0 as isize + 1), 1, src_w_i);
                    let count = 4u32 * (sx1 - sx0) as u32;
                    let mut sum = 0u32;
                    for sy in sy0..sy1 {
                        let srow = src.row_ptr(sy).cast::<u16>();
                        for sx in sx0..sx1 {
                            // SAFETY: sy < src.height and sx < src.width.
                            sum += unsafe { ptr::read_unaligned(srow.add(sx)) } as u32;
                        }
                    }
                    // SAFETY: y < dst.height and x < dst.width.
                    unsafe {
                        ptr::write_unaligned(dst_row.add(x), ((sum + (count >> 1)) / count) as u16);
                    }
                }
            } else {
                let dy_count = (sy1 - sy0) as u32;
                for x in 0..x_end {
                    let sx0 = clamp_idx(x as isize * 4, 0, max_sx);
                    let sx1 = clamp_idx((x as isize * 4 + 4).max(sx0 as isize + 1), 1, src_w_i);
                    let count = dy_count * (sx1 - sx0) as u32;
                    let mut sum = 0u32;
                    for sy in sy0..sy1 {
                        let srow = src.row_ptr(sy).cast::<u16>();
                        for sx in sx0..sx1 {
                            // SAFETY: sy < src.height and sx < src.width.
                            sum += unsafe { ptr::read_unaligned(srow.add(sx)) } as u32;
                        }
                    }
                    // SAFETY: y < dst.height and x < dst.width.
                    unsafe {
                        ptr::write_unaligned(dst_row.add(x), ((sum + (count >> 1)) / count) as u16);
                    }
                }
            }
        }
        return;
    }

    // Generic box filter fallback for NV12 / other formats.
    let params = BoxFilterParams {
        gw,
        bw: 4.0,
        bh: 4.0,
        scale_x: 4.0,
        scale_y: 4.0,
        crop_x: 0,
        crop_y: 0,
        y_max,
        swap: false,
    };
    box_filter_band(dst, src, &params, y0, y1);
}

fn run_kernel(k: &_cl_kernel, gw: usize, gh: usize) -> cl_int {
    let pool = ThreadPool::global();
    match k.name.as_str() {
        "copyImage" => {
            let Some(dst) = ImgView::from_ptr(arg_mem(k, 0)) else {
                return CL_INVALID_MEM_OBJECT;
            };
            let Some(src) = ImgView::from_ptr(arg_mem(k, 1)) else {
                return CL_INVALID_MEM_OBJECT;
            };
            let swap = arg_as::<cl_uint>(k, 2) != 0;
            let w = gw.min(dst.width).min(src.width);
            let h = gh.min(dst.height).min(src.height);
            pool.run_bands(w, h, &|y0, y1| {
                for y in y0..y1 {
                    for x in 0..w {
                        copy_pixel(&dst, x, y, &src, x, y, swap);
                    }
                }
            });
        }
        "rotateImage" => {
            let Some(dst) = ImgView::from_ptr(arg_mem(k, 0)) else {
                return CL_INVALID_MEM_OBJECT;
            };
            let Some(src) = ImgView::from_ptr(arg_mem(k, 1)) else {
                return CL_INVALID_MEM_OBJECT;
            };
            let dw = arg_as::<cl_int>(k, 2) as isize;
            let dh = arg_as::<cl_int>(k, 3) as isize;
            let sw = arg_as::<cl_int>(k, 4) as isize;
            let sh = arg_as::<cl_int>(k, 5) as isize;
            let sin_t = arg_as::<f32>(k, 6);
            let cos_t = arg_as::<f32>(k, 7);
            if src.width == 0 || src.height == 0 {
                return CL_SUCCESS;
            }
            let w = gw.min(dst.width);
            let h = gh.min(dst.height);
            let src_w = src.width as isize;
            let src_h = src.height as isize;
            pool.run_bands(w, h, &|y0, y1| {
                for y in y0..y1 {
                    let ty = (y as isize - dh / 2) as f32;
                    for x in 0..w {
                        let tx = (x as isize - dw / 2) as f32;
                        let sx = ((tx * cos_t + ty * sin_t) as isize + sw / 2).rem_euclid(src_w);
                        let sy = ((tx * -sin_t + ty * cos_t) as isize + sh / 2).rem_euclid(src_h);
                        copy_pixel(&dst, x, y, &src, sx as usize, sy as usize, false);
                    }
                }
            });
        }
        "flipImage" => {
            let Some(dst) = ImgView::from_ptr(arg_mem(k, 0)) else {
                return CL_INVALID_MEM_OBJECT;
            };
            let Some(src) = ImgView::from_ptr(arg_mem(k, 1)) else {
                return CL_INVALID_MEM_OBJECT;
            };
            let w = arg_as::<cl_int>(k, 2) as isize;
            let h = arg_as::<cl_int>(k, 3) as isize;
            let in_stride = arg_as::<cl_uint>(k, 4) as usize;
            let out_stride = arg_as::<cl_uint>(k, 5) as usize;
            let in_uv = arg_as::<cl_uint>(k, 6) as usize;
            let out_uv = arg_as::<cl_uint>(k, 7) as usize;
            let swap = arg_as::<cl_uint>(k, 8);
            let dir = arg_as::<cl_int>(k, 9);
            alogd!(
                "flipImage {}x{} in {}/{} out {}/{} swap {} dir {} src {} dst {}",
                w,
                h,
                in_stride,
                in_uv,
                out_stride,
                out_uv,
                swap,
                dir,
                src.size,
                dst.size
            );
            pool.run_bands(gw, gh, &|y0, y1| {
                let sbase = src.base as *const u8;
                let dbase = dst.base as *mut u8;
                for y in y0..y1 {
                    let sy = if dir == 2 || dir == 3 {
                        h - y as isize - 1
                    } else {
                        y as isize
                    };
                    if sy < 0 {
                        continue;
                    }
                    let sy = sy as usize;
                    for x in 0..gw {
                        let sx = if dir == 1 || dir == 3 {
                            w - x as isize - 1
                        } else {
                            x as isize
                        };
                        if sx < 0 {
                            continue;
                        }
                        let sx = sx as usize;
                        if in_uv == 0 {
                            let d = y * out_stride + x;
                            let s = sy * in_stride + sx;
                            if d < dst.size && s < src.size {
                                // SAFETY: Checked d < dst.size and s < src.size.
                                unsafe {
                                    *dbase.add(d) = *sbase.add(s);
                                }
                            }
                        } else {
                            let d = y * out_stride + x * 2 + out_uv;
                            let s = sy * in_stride + sx * 2 + in_uv;
                            if d + 1 < dst.size && s + 1 < src.size {
                                let (o0, o1) = if swap == 1 { (1, 0) } else { (0, 1) };
                                // SAFETY: Checked d + 1 < dst.size and s + 1 < src.size.
                                unsafe {
                                    *dbase.add(d) = *sbase.add(s + o0);
                                    *dbase.add(d + 1) = *sbase.add(s + o1);
                                }
                            }
                        }
                    }
                }
            });
        }
        "boxfilter_single_plane" => {
            let Some(src) = ImgView::from_ptr(arg_mem(k, 0)) else {
                return CL_INVALID_MEM_OBJECT;
            };
            let Some(dst) = ImgView::from_ptr(arg_mem(k, 1)) else {
                return CL_INVALID_MEM_OBJECT;
            };
            let box_sz = arg_as::<[f32; 2]>(k, 3);
            let scale = arg_as::<[f32; 2]>(k, 4);
            let swap = arg_as::<cl_uint>(k, 5) != 0;
            let y_max = arg_as::<f32>(k, 6);
            let crop = arg_as::<[i32; 2]>(k, 7);
            let h = gh.min(dst.height);
            let w = gw.min(dst.width);
            let params = BoxFilterParams {
                gw,
                bw: box_sz[0],
                bh: box_sz[1],
                scale_x: scale[0],
                scale_y: scale[1],
                crop_x: crop[0],
                crop_y: crop[1],
                y_max,
                swap,
            };
            pool.run_bands(w, h, &|y0, y1| {
                box_filter_band(dst, src, &params, y0, y1);
            });
        }
        "boxfilter_single_plane_twoops" => {
            let Some(src) = ImgView::from_ptr(arg_mem(k, 0)) else {
                return CL_INVALID_MEM_OBJECT;
            };
            let Some(dst) = ImgView::from_ptr(arg_mem(k, 1)) else {
                return CL_INVALID_MEM_OBJECT;
            };
            let Some(dst2) = ImgView::from_ptr(arg_mem(k, 2)) else {
                return CL_INVALID_MEM_OBJECT;
            };
            let box_sz = arg_as::<[f32; 2]>(k, 4);
            let box_sz2 = arg_as::<[f32; 2]>(k, 5);
            let scale = arg_as::<[f32; 2]>(k, 6);
            let scale2 = arg_as::<[f32; 2]>(k, 7);
            let y_max = arg_as::<f32>(k, 8);
            let swap = arg_as::<cl_uint>(k, 13) != 0;
            let swap2 = arg_as::<cl_uint>(k, 14) != 0;
            let crop = arg_as::<[i32; 2]>(k, 15);
            let crop2 = arg_as::<[i32; 2]>(k, 16);
            let p1 = BoxFilterParams {
                gw,
                bw: box_sz[0],
                bh: box_sz[1],
                scale_x: scale[0],
                scale_y: scale[1],
                crop_x: crop[0],
                crop_y: crop[1],
                y_max,
                swap,
            };
            let h1 = gh.min(dst.height);
            pool.run_bands(gw.min(dst.width), h1, &|y0, y1| {
                box_filter_band(dst, src, &p1, y0, y1);
            });
            let p2 = BoxFilterParams {
                gw,
                bw: box_sz2[0],
                bh: box_sz2[1],
                scale_x: scale2[0],
                scale_y: scale2[1],
                crop_x: crop2[0],
                crop_y: crop2[1],
                y_max,
                swap: swap2,
            };
            let h2 = gh.min(dst2.height);
            pool.run_bands(gw.min(dst2.width), h2, &|y0, y1| {
                box_filter_band(dst2, src, &p2, y0, y1);
            });
        }
        "ds4_single_plane" => {
            let Some(src) = ImgView::from_ptr(arg_mem(k, 0)) else {
                return CL_INVALID_MEM_OBJECT;
            };
            let Some(dst) = ImgView::from_ptr(arg_mem(k, 1)) else {
                return CL_INVALID_MEM_OBJECT;
            };
            let y_max = arg_as::<f32>(k, 4);
            let h = gh.min(dst.height);
            let w = gw.min(dst.width);
            pool.run_bands(w, h, &|y0, y1| {
                ds4_band(dst, src, gw, y0, y1, y_max);
            });
        }
        "p010_to_pd10" => {
            let Some(dst) = ImgView::from_ptr(arg_mem(k, 0)) else {
                return CL_INVALID_MEM_OBJECT;
            };
            let Some(src) = ImgView::from_ptr(arg_mem(k, 1)) else {
                return CL_INVALID_MEM_OBJECT;
            };
            let in_stride = arg_as::<cl_uint>(k, 2) as usize;
            let in_scanline = arg_as::<cl_uint>(k, 3) as usize;
            let out_stride = arg_as::<cl_uint>(k, 4) as usize;
            let chroma_off = in_stride.saturating_mul(in_scanline);
            let pitch = in_stride / 2;
            pool.run_bands(gw, gh, &|y0, y1| {
                let sbase = src.base as *const u8;
                let dbase = dst.base as *mut u8;
                for y in y0..y1 {
                    let luma_byte_off = (in_stride * 2).saturating_mul(y);
                    let chroma_byte_off = chroma_off.saturating_add(in_stride.saturating_mul(y));
                    let out_row_off = out_stride.saturating_mul(y);
                    for x in 0..gw {
                        let y_end_byte = luma_byte_off + (pitch + 2 * x + 2) * 2;
                        let c_end_byte = chroma_byte_off + (2 * x + 2) * 2;
                        let o_end_byte = out_row_off + x * 8 + 8;
                        if y_end_byte > src.size || c_end_byte > src.size || o_end_byte > dst.size {
                            continue;
                        }
                        // SAFETY: Exact byte bounds checked against src.size and dst.size above.
                        unsafe {
                            let row = sbase.add(luma_byte_off).cast::<u16>();
                            let crow = sbase.add(chroma_byte_off).cast::<u16>();
                            let y0v = ptr::read_unaligned(row.add(2 * x)) >> 6;
                            let y1v = ptr::read_unaligned(row.add(2 * x + 1)) >> 6;
                            let y2v = ptr::read_unaligned(row.add(pitch + 2 * x)) >> 6;
                            let y3v = ptr::read_unaligned(row.add(pitch + 2 * x + 1)) >> 6;
                            let cb = ptr::read_unaligned(crow.add(2 * x)) >> 6;
                            let cr = ptr::read_unaligned(crow.add(2 * x + 1)) >> 6;

                            let out = dbase.add(out_row_off + x * 8);
                            *out.add(0) = (y0v >> 2) as u8;
                            *out.add(1) = (y2v >> 2) as u8;
                            *out.add(2) = (y1v >> 2) as u8;
                            *out.add(3) = (y3v >> 2) as u8;
                            *out.add(4) = (cb >> 2) as u8;
                            *out.add(5) = (cr >> 2) as u8;
                            *out.add(6) = ((y0v & 3)
                                | ((y2v & 3) << 2)
                                | ((y1v & 3) << 4)
                                | ((y3v & 3) << 6)) as u8;
                            *out.add(7) = ((cb & 3) | ((cr & 3) << 2)) as u8;
                        }
                    }
                }
            });
        }
        other => {
            aloge!("Kernel {} isn't implemented", other);
            return CL_INVALID_KERNEL;
        }
    }
    CL_SUCCESS
}

// ---------------------------------------------------------------------------
// OpenCL 2.0 C ABI exports
// ---------------------------------------------------------------------------

#[no_mangle]
pub unsafe extern "C" fn clGetPlatformIDs(
    num_entries: cl_uint,
    platforms: *mut *mut _cl_platform_id,
    num_platforms: *mut cl_uint,
) -> cl_int {
    if !platforms.is_null() && num_entries > 0 {
        // SAFETY: Caller guarantees platforms has space for at least num_entries pointers.
        unsafe {
            *platforms = ptr::addr_of_mut!(G_PLATFORM);
        }
    }
    if !num_platforms.is_null() {
        // SAFETY: Caller provided a valid output pointer.
        unsafe {
            *num_platforms = 1;
        }
    }
    CL_SUCCESS
}

#[no_mangle]
pub unsafe extern "C" fn clGetDeviceIDs(
    _platform: *mut _cl_platform_id,
    device_type: cl_device_type,
    num_entries: cl_uint,
    devices: *mut *mut _cl_device_id,
    num_devices: *mut cl_uint,
) -> cl_int {
    if (device_type & (CL_DEVICE_TYPE_GPU | CL_DEVICE_TYPE_DEFAULT)) == 0 {
        return CL_DEVICE_NOT_FOUND;
    }
    if !devices.is_null() && num_entries > 0 {
        // SAFETY: Caller guarantees devices has space for at least num_entries pointers.
        unsafe {
            *devices = ptr::addr_of_mut!(G_DEVICE);
        }
    }
    if !num_devices.is_null() {
        // SAFETY: Caller provided a valid output pointer.
        unsafe {
            *num_devices = 1;
        }
    }
    CL_SUCCESS
}

#[no_mangle]
pub unsafe extern "C" fn clGetDeviceInfo(
    _device: *mut _cl_device_id,
    param: cl_device_info,
    value_size: usize,
    value: *mut c_void,
    size_ret: *mut usize,
) -> cl_int {
    match param {
        CL_DEVICE_TYPE => return_val(CL_DEVICE_TYPE_GPU, value_size, value, size_ret),
        CL_DEVICE_NAME => return_info(b"QUALCOMM Adreno(TM) 730\0", value_size, value, size_ret),
        CL_DEVICE_VENDOR => return_info(b"QUALCOMM\0", value_size, value, size_ret),
        CL_DEVICE_VERSION => {
            return_info(b"OpenCL 2.0 Adreno(TM) 730\0", value_size, value, size_ret)
        }
        CL_DRIVER_VERSION => return_info(b"OpenCL 2.0 CPU\0", value_size, value, size_ret),
        CL_DEVICE_OPENCL_C_VERSION => return_info(
            b"OpenCL C 2.0 Adreno(TM) 730\0",
            value_size,
            value,
            size_ret,
        ),
        CL_DEVICE_EXTENSIONS => return_info(
            b"cl_khr_fp16 cl_khr_3d_image_writes cl_qcom_ext_host_ptr \
              cl_qcom_ion_host_ptr cl_qcom_other_image cl_qcom_extract_image_plane \
              cl_qcom_android_native_buffer_host_ptr\0",
            value_size,
            value,
            size_ret,
        ),
        CL_DEVICE_IMAGE_SUPPORT | CL_DEVICE_AVAILABLE | CL_DEVICE_COMPILER_AVAILABLE => {
            return_val(CL_TRUE, value_size, value, size_ret)
        }
        CL_DEVICE_IMAGE2D_MAX_WIDTH | CL_DEVICE_IMAGE2D_MAX_HEIGHT => {
            return_val(16384usize, value_size, value, size_ret)
        }
        CL_DEVICE_MAX_WORK_GROUP_SIZE => return_val(1024usize, value_size, value, size_ret),
        CL_DEVICE_MAX_COMPUTE_UNITS => return_val(8u32, value_size, value, size_ret),
        CL_DEVICE_GLOBAL_MEM_SIZE | CL_DEVICE_MAX_MEM_ALLOC_SIZE => {
            return_val(1u64 << 30, value_size, value, size_ret)
        }
        CL_DEVICE_PAGE_SIZE_QCOM => return_val(4096usize, value_size, value, size_ret),
        CL_DEVICE_EXT_MEM_PADDING_IN_BYTES_QCOM => return_val(0usize, value_size, value, size_ret),
        CL_DEVICE_SVM_CAPABILITIES => return_val(
            CL_DEVICE_SVM_COARSE_GRAIN_BUFFER | CL_DEVICE_SVM_FINE_GRAIN_BUFFER,
            value_size,
            value,
            size_ret,
        ),
        _ => {
            if !value.is_null() {
                // SAFETY: Caller guarantees `value` is writable for `value_size` bytes.
                unsafe {
                    ptr::write_bytes(value.cast::<u8>(), 0, value_size);
                }
            }
            if !size_ret.is_null() {
                // SAFETY: Caller provided a valid size_ret pointer.
                unsafe {
                    *size_ret = value_size;
                }
            }
            CL_SUCCESS
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn clReleaseDevice(_device: *mut _cl_device_id) -> cl_int {
    CL_SUCCESS
}

#[no_mangle]
pub unsafe extern "C" fn clCreateContext(
    _props: *const cl_context_properties,
    _num_devices: cl_uint,
    _devices: *const *mut _cl_device_id,
    _pfn_notify: Option<unsafe extern "C" fn(*const c_char, *const c_void, usize, *mut c_void)>,
    _user_data: *mut c_void,
    err: *mut cl_int,
) -> *mut _cl_context {
    if !err.is_null() {
        // SAFETY: Caller provided a valid err pointer.
        unsafe {
            *err = CL_SUCCESS;
        }
    }
    Box::into_raw(Box::new(_cl_context {
        refs: AtomicI32::new(1),
    }))
}

#[no_mangle]
pub unsafe extern "C" fn clReleaseContext(ctx: *mut _cl_context) -> cl_int {
    if ctx.is_null() {
        return CL_INVALID_CONTEXT;
    }
    // SAFETY: ctx was allocated by Box::into_raw in clCreateContext.
    if unsafe { (*ctx).refs.fetch_sub(1, Ordering::AcqRel) } == 1 {
        // SAFETY: Last reference dropped; reclaim Box.
        unsafe {
            drop(Box::from_raw(ctx));
        }
    }
    CL_SUCCESS
}

#[no_mangle]
pub unsafe extern "C" fn clCreateCommandQueue(
    _ctx: *mut _cl_context,
    _device: *mut _cl_device_id,
    _props: cl_command_queue_properties,
    err: *mut cl_int,
) -> *mut _cl_command_queue {
    if !err.is_null() {
        // SAFETY: Caller provided a valid err pointer.
        unsafe {
            *err = CL_SUCCESS;
        }
    }
    Box::into_raw(Box::new(_cl_command_queue {
        refs: AtomicI32::new(1),
    }))
}

#[no_mangle]
pub unsafe extern "C" fn clReleaseCommandQueue(q: *mut _cl_command_queue) -> cl_int {
    if q.is_null() {
        return CL_INVALID_COMMAND_QUEUE;
    }
    // SAFETY: q was allocated by Box::into_raw in clCreateCommandQueue.
    if unsafe { (*q).refs.fetch_sub(1, Ordering::AcqRel) } == 1 {
        // SAFETY: Last reference dropped; reclaim Box.
        unsafe {
            drop(Box::from_raw(q));
        }
    }
    CL_SUCCESS
}

#[no_mangle]
pub unsafe extern "C" fn clCreateProgramWithSource(
    _ctx: *mut _cl_context,
    count: cl_uint,
    strings: *const *const c_char,
    lengths: *const usize,
    err: *mut cl_int,
) -> *mut _cl_program {
    let mut source = Vec::new();
    if !strings.is_null() {
        for i in 0..count as usize {
            // SAFETY: Caller guarantees strings has `count` entries.
            let s = unsafe { *strings.add(i) };
            if s.is_null() {
                continue;
            }
            let len = if !lengths.is_null() {
                // SAFETY: Caller guarantees lengths has `count` entries when non-null.
                unsafe { *lengths.add(i) }
            } else {
                0
            };
            if len > 0 {
                // SAFETY: Caller guarantees `s` points to `len` readable bytes.
                source
                    .extend_from_slice(unsafe { std::slice::from_raw_parts(s.cast::<u8>(), len) });
            } else {
                // SAFETY: Zero length indicates NUL-terminated C string per OpenCL spec.
                source.extend_from_slice(unsafe { CStr::from_ptr(s) }.to_bytes());
            }
        }
    }
    if !err.is_null() {
        // SAFETY: Caller provided a valid err pointer.
        unsafe {
            *err = CL_SUCCESS;
        }
    }
    Box::into_raw(Box::new(_cl_program {
        refs: AtomicI32::new(1),
        source,
    }))
}

#[no_mangle]
pub unsafe extern "C" fn clCreateProgramWithBinary(
    _ctx: *mut _cl_context,
    _num_devices: cl_uint,
    _devices: *const *mut _cl_device_id,
    lengths: *const usize,
    binaries: *const *const u8,
    binary_status: *mut cl_int,
    err: *mut cl_int,
) -> *mut _cl_program {
    let mut source = Vec::new();
    if !lengths.is_null() && !binaries.is_null() {
        // SAFETY: OpenCL spec guarantees at least 1 device entry here.
        let (len, ptr_bin) = unsafe { (*lengths, *binaries) };
        if len > 0 && !ptr_bin.is_null() {
            // SAFETY: Caller guarantees ptr_bin has `len` readable bytes.
            source.extend_from_slice(unsafe { std::slice::from_raw_parts(ptr_bin, len) });
        }
    }
    if !binary_status.is_null() {
        // SAFETY: Caller provided a valid binary_status pointer.
        unsafe {
            *binary_status = CL_SUCCESS;
        }
    }
    if !err.is_null() {
        // SAFETY: Caller provided a valid err pointer.
        unsafe {
            *err = CL_SUCCESS;
        }
    }
    Box::into_raw(Box::new(_cl_program {
        refs: AtomicI32::new(1),
        source,
    }))
}

#[no_mangle]
pub unsafe extern "C" fn clBuildProgram(
    _program: *mut _cl_program,
    _num_devices: cl_uint,
    _device_list: *const *mut _cl_device_id,
    _options: *const c_char,
    _pfn_notify: Option<unsafe extern "C" fn(*mut _cl_program, *mut c_void)>,
    _user_data: *mut c_void,
) -> cl_int {
    CL_SUCCESS
}

#[no_mangle]
pub unsafe extern "C" fn clGetProgramBuildInfo(
    _program: *mut _cl_program,
    _device: *mut _cl_device_id,
    param: cl_program_build_info,
    value_size: usize,
    value: *mut c_void,
    size_ret: *mut usize,
) -> cl_int {
    if param == CL_PROGRAM_BUILD_STATUS {
        return return_val(CL_BUILD_SUCCESS, value_size, value, size_ret);
    }
    return_info(b"\0", value_size, value, size_ret)
}

#[no_mangle]
pub unsafe extern "C" fn clGetProgramInfo(
    program: *mut _cl_program,
    param: cl_program_info,
    value_size: usize,
    value: *mut c_void,
    size_ret: *mut usize,
) -> cl_int {
    if program.is_null() {
        return CL_INVALID_PROGRAM;
    }
    // SAFETY: program is non-null and alive.
    let prog = unsafe { &*program };
    match param {
        CL_PROGRAM_NUM_DEVICES => return_val(1u32, value_size, value, size_ret),
        CL_PROGRAM_DEVICES => return_val(ptr::addr_of_mut!(G_DEVICE), value_size, value, size_ret),
        CL_PROGRAM_BINARY_SIZES => return_val(prog.source.len(), value_size, value, size_ret),
        CL_PROGRAM_BINARIES => {
            if !value.is_null() {
                // SAFETY: Caller passed a pointer to an array of `unsigned char*`.
                let dst = unsafe { *value.cast::<*mut u8>() };
                if !dst.is_null() && !prog.source.is_empty() {
                    // SAFETY: Caller allocated at least prog.source.len() bytes at dst.
                    unsafe {
                        ptr::copy_nonoverlapping(prog.source.as_ptr(), dst, prog.source.len());
                    }
                }
            }
            if !size_ret.is_null() {
                // SAFETY: Caller provided a valid size_ret pointer.
                unsafe {
                    *size_ret = std::mem::size_of::<*mut u8>();
                }
            }
            CL_SUCCESS
        }
        CL_PROGRAM_SOURCE => {
            let mut buf = prog.source.clone();
            buf.push(0);
            return_info(&buf, value_size, value, size_ret)
        }
        _ => {
            if !value.is_null() {
                // SAFETY: Caller guarantees value is writable for value_size bytes.
                unsafe {
                    ptr::write_bytes(value.cast::<u8>(), 0, value_size);
                }
            }
            if !size_ret.is_null() {
                // SAFETY: Caller provided a valid size_ret pointer.
                unsafe {
                    *size_ret = value_size;
                }
            }
            CL_SUCCESS
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn clReleaseProgram(p: *mut _cl_program) -> cl_int {
    if p.is_null() {
        return CL_INVALID_PROGRAM;
    }
    // SAFETY: p was allocated by Box::into_raw.
    if unsafe { (*p).refs.fetch_sub(1, Ordering::AcqRel) } == 1 {
        // SAFETY: Last reference dropped; reclaim Box.
        unsafe {
            drop(Box::from_raw(p));
        }
    }
    CL_SUCCESS
}

#[no_mangle]
pub unsafe extern "C" fn clCreateKernel(
    _program: *mut _cl_program,
    name: *const c_char,
    err: *mut cl_int,
) -> *mut _cl_kernel {
    let kname = if name.is_null() {
        String::new()
    } else {
        // SAFETY: Caller provided a NUL-terminated kernel name string.
        unsafe { CStr::from_ptr(name) }
            .to_string_lossy()
            .into_owned()
    };
    if !err.is_null() {
        // SAFETY: Caller provided a valid err pointer.
        unsafe {
            *err = CL_SUCCESS;
        }
    }
    Box::into_raw(Box::new(_cl_kernel {
        refs: AtomicI32::new(1),
        name: kname,
        args: BTreeMap::new(),
    }))
}

#[no_mangle]
pub unsafe extern "C" fn clReleaseKernel(k: *mut _cl_kernel) -> cl_int {
    if k.is_null() {
        return CL_INVALID_KERNEL;
    }
    // SAFETY: k was allocated by Box::into_raw in clCreateKernel.
    if unsafe { (*k).refs.fetch_sub(1, Ordering::AcqRel) } == 1 {
        // SAFETY: Last reference dropped; reclaim Box.
        unsafe {
            drop(Box::from_raw(k));
        }
    }
    CL_SUCCESS
}

#[no_mangle]
pub unsafe extern "C" fn clSetKernelArg(
    k: *mut _cl_kernel,
    index: cl_uint,
    size: usize,
    value: *const c_void,
) -> cl_int {
    if k.is_null() {
        return CL_INVALID_KERNEL;
    }
    let bytes = if !value.is_null() && size > 0 {
        // SAFETY: Caller guarantees `value` points to `size` readable bytes.
        unsafe { std::slice::from_raw_parts(value.cast::<u8>(), size) }.to_vec()
    } else {
        vec![0u8; size]
    };
    // SAFETY: k is a valid non-null kernel handle owned by the caller.
    unsafe {
        (*k).args.insert(index, bytes);
    }
    CL_SUCCESS
}

#[no_mangle]
pub unsafe extern "C" fn clSetKernelArgSVMPointer(
    k: *mut _cl_kernel,
    index: cl_uint,
    arg_value: *const c_void,
) -> cl_int {
    if k.is_null() {
        return CL_INVALID_KERNEL;
    }
    let ptr_val = arg_value as usize;
    // SAFETY: Passing stack address of ptr_val with its exact byte size.
    unsafe {
        clSetKernelArg(
            k,
            index,
            std::mem::size_of::<usize>(),
            (&ptr_val as *const usize).cast::<c_void>(),
        )
    }
}

#[no_mangle]
pub unsafe extern "C" fn clSVMAlloc(
    _ctx: *mut _cl_context,
    _flags: cl_svm_mem_flags,
    size: usize,
    alignment: cl_uint,
) -> *mut c_void {
    if size == 0 {
        return ptr::null_mut();
    }
    let mut align = if alignment != 0 {
        alignment as usize
    } else {
        16
    };
    align = align
        .max(std::mem::size_of::<*mut c_void>())
        .next_power_of_two();
    let mut out: *mut c_void = ptr::null_mut();
    // SAFETY: align is a power-of-two multiple of sizeof(void*).
    if unsafe { posix_memalign(&mut out, align, size) } != 0 || out.is_null() {
        return ptr::null_mut();
    }
    // SAFETY: out points to `size` freshly allocated writable bytes.
    unsafe {
        ptr::write_bytes(out.cast::<u8>(), 0, size);
    }
    out
}

#[no_mangle]
pub unsafe extern "C" fn clSVMFree(_ctx: *mut _cl_context, svm_pointer: *mut c_void) {
    // SAFETY: svm_pointer was allocated by posix_memalign in clSVMAlloc (or is null).
    unsafe {
        free(svm_pointer);
    }
}

#[no_mangle]
pub unsafe extern "C" fn clCreateBuffer(
    _ctx: *mut _cl_context,
    flags: cl_mem_flags,
    size: usize,
    host_ptr: *mut c_void,
    err: *mut cl_int,
) -> *mut _cl_mem {
    let mut m = Box::new(_cl_mem {
        refs: AtomicI32::new(1),
        image: false,
        base: ptr::null_mut(),
        size,
        extent: 0,
        mapping: ptr::null_mut(),
        mapping_size: 0,
        owned: Vec::new(),
        parent: ptr::null_mut(),
        format: cl_image_format::default(),
        width: 0,
        height: 0,
        slice_height: 0,
        row_pitch: 0,
        channels: 1,
        channel_bytes: 1,
    });
    m.base = resolve_host_ptr(flags, host_ptr, size, &mut m);
    if m.extent > m.size {
        m.size = m.extent;
    }
    if m.base.is_null() {
        m.owned.resize(size, 0);
        m.base = m.owned.as_mut_ptr();
        if !host_ptr.is_null() && (flags & CL_MEM_COPY_HOST_PTR) != 0 && size > 0 {
            // SAFETY: CL_MEM_COPY_HOST_PTR guarantees host_ptr has `size` readable bytes.
            unsafe {
                ptr::copy_nonoverlapping(host_ptr.cast::<u8>(), m.base, size);
            }
        }
    }
    if !err.is_null() {
        // SAFETY: Caller provided a valid err pointer.
        unsafe {
            *err = CL_SUCCESS;
        }
    }
    Box::into_raw(m)
}

#[no_mangle]
pub unsafe extern "C" fn clCreateImage(
    _ctx: *mut _cl_context,
    flags: cl_mem_flags,
    format: *const cl_image_format,
    desc: *const cl_image_desc,
    host_ptr: *mut c_void,
    err: *mut cl_int,
) -> *mut _cl_mem {
    if format.is_null() || desc.is_null() {
        if !err.is_null() {
            // SAFETY: Caller provided a valid err pointer.
            unsafe {
                *err = CL_INVALID_VALUE;
            }
        }
        return ptr::null_mut();
    }
    // SAFETY: Checked format and desc non-null above.
    let (fmt, d) = unsafe { (*format, &*desc) };
    let channels = channel_count(fmt.image_channel_order);
    let channel_bytes = channel_size(fmt.image_channel_data_type);
    let is_p010 = matches!(
        fmt.image_channel_order,
        CL_QCOM_P010 | CL_QCOM_P010_Y | CL_QCOM_P010_UV
    );

    let mut width = d.image_width;
    let mut height = d.image_height;
    let mut row_pitch = if d.image_row_pitch != 0 {
        d.image_row_pitch
    } else if is_p010 && d.mem_object.is_null() {
        // Qualcomm Venus / Adreno P010 linear buffers align stride to 256 bytes and scanlines to 32.
        (width * channels * channel_bytes + 255) & !255
    } else {
        width * channels * channel_bytes
    };
    let mut slice_height = if is_p010 && d.mem_object.is_null() {
        (height + 31) & !31
    } else {
        height
    };

    let mut m = Box::new(_cl_mem {
        refs: AtomicI32::new(1),
        image: true,
        base: ptr::null_mut(),
        size: 0,
        extent: 0,
        mapping: ptr::null_mut(),
        mapping_size: 0,
        owned: Vec::new(),
        parent: ptr::null_mut(),
        format: fmt,
        width,
        height,
        slice_height,
        row_pitch,
        channels,
        channel_bytes,
    });

    if !d.mem_object.is_null() {
        let parent_ptr = d.mem_object;
        // SAFETY: Caller provided a live parent cl_mem in desc.mem_object.
        let parent = unsafe { &*parent_ptr };
        parent.refs.fetch_add(1, Ordering::Relaxed);
        m.parent = parent_ptr;
        m.base = parent.base;
        if d.image_row_pitch == 0 && parent.image {
            row_pitch = parent.row_pitch;
        }
        if matches!(fmt.image_channel_order, CL_QCOM_NV12_UV | CL_QCOM_P010_UV) && parent.image {
            let y_scan = if parent.slice_height != 0 {
                parent.slice_height
            } else {
                parent.height
            };
            // SAFETY: UV plane starts immediately after the Y plane inside the parent buffer.
            m.base = unsafe { parent.base.add(parent.row_pitch * y_scan) };
            if width == parent.width && height == parent.height {
                width /= 2;
                height /= 2;
            }
            slice_height = y_scan / 2;
        } else if parent.image && parent.slice_height != 0 {
            slice_height = parent.slice_height;
        }
        m.width = width;
        m.height = height;
        m.row_pitch = row_pitch;
        m.slice_height = slice_height;
        m.size = row_pitch * slice_height;
    } else {
        let mut total = row_pitch * slice_height;
        if matches!(fmt.image_channel_order, CL_QCOM_NV12 | CL_QCOM_P010) {
            total = total * 3 / 2;
        }
        m.size = total;
        m.base = resolve_host_ptr(flags, host_ptr, total, &mut m);
        if m.base.is_null() {
            m.owned.resize(total, 0);
            m.base = m.owned.as_mut_ptr();
        }
    }

    let raw = Box::into_raw(m);
    if !err.is_null() {
        // SAFETY: Caller provided a valid err pointer.
        unsafe {
            *err = CL_SUCCESS;
        }
    }
    raw
}

#[no_mangle]
pub unsafe extern "C" fn clCreateImage2D(
    ctx: *mut _cl_context,
    flags: cl_mem_flags,
    format: *const cl_image_format,
    width: usize,
    height: usize,
    pitch: usize,
    host_ptr: *mut c_void,
    err: *mut cl_int,
) -> *mut _cl_mem {
    let desc = cl_image_desc {
        image_type: CL_MEM_OBJECT_IMAGE2D,
        image_width: width,
        image_height: height,
        image_depth: 0,
        image_array_size: 0,
        image_row_pitch: pitch,
        image_slice_pitch: 0,
        num_mip_levels: 0,
        num_samples: 0,
        mem_object: ptr::null_mut(),
    };
    // SAFETY: Forwarding validated stack descriptor to clCreateImage.
    unsafe { clCreateImage(ctx, flags, format, &desc, host_ptr, err) }
}

#[no_mangle]
pub unsafe extern "C" fn clReleaseMemObject(m: *mut _cl_mem) -> cl_int {
    if m.is_null() {
        return CL_INVALID_MEM_OBJECT;
    }
    // SAFETY: m was allocated by Box::into_raw in clCreateBuffer / clCreateImage.
    if unsafe { (*m).refs.fetch_sub(1, Ordering::AcqRel) } == 1 {
        // SAFETY: Last reference dropped; unmap any dma-buf, release parent, and free Box.
        let mem = unsafe { Box::from_raw(m) };
        if !mem.mapping.is_null() {
            // SAFETY: mapping was returned by mmap with mapping_size.
            unsafe {
                munmap(mem.mapping, mem.mapping_size);
            }
        }
        if !mem.parent.is_null() {
            // SAFETY: parent refcount was incremented when creating this sub-image.
            unsafe {
                clReleaseMemObject(mem.parent);
            }
        }
    }
    CL_SUCCESS
}

#[no_mangle]
pub unsafe extern "C" fn clCreateSampler(
    _ctx: *mut _cl_context,
    normalized: cl_bool,
    addressing: cl_addressing_mode,
    _filter: cl_filter_mode,
    err: *mut cl_int,
) -> *mut _cl_sampler {
    if !err.is_null() {
        // SAFETY: Caller provided a valid err pointer.
        unsafe {
            *err = CL_SUCCESS;
        }
    }
    Box::into_raw(Box::new(_cl_sampler {
        refs: AtomicI32::new(1),
        normalized,
        addressing,
    }))
}

#[no_mangle]
pub unsafe extern "C" fn clReleaseSampler(s: *mut _cl_sampler) -> cl_int {
    if s.is_null() {
        return CL_INVALID_SAMPLER;
    }
    // SAFETY: s was allocated by Box::into_raw in clCreateSampler.
    if unsafe { (*s).refs.fetch_sub(1, Ordering::AcqRel) } == 1 {
        // SAFETY: Last reference dropped; reclaim Box.
        unsafe {
            drop(Box::from_raw(s));
        }
    }
    CL_SUCCESS
}

fn set_event(event: *mut *mut _cl_event) {
    if !event.is_null() {
        let ev = Box::into_raw(Box::new(_cl_event {
            refs: AtomicI32::new(1),
        }));
        // SAFETY: Caller provided a valid event output pointer.
        unsafe {
            *event = ev;
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn clEnqueueNDRangeKernel(
    _q: *mut _cl_command_queue,
    k: *mut _cl_kernel,
    dims: cl_uint,
    _global_offset: *const usize,
    global: *const usize,
    _local: *const usize,
    _num_wait: cl_uint,
    _wait_list: *const *mut _cl_event,
    event: *mut *mut _cl_event,
) -> cl_int {
    if k.is_null() {
        return CL_INVALID_KERNEL;
    }
    if global.is_null() || dims == 0 {
        return CL_INVALID_VALUE;
    }
    // SAFETY: Caller guarantees global has `dims >= 1` entries and k is live.
    let (gw, gh, kern) = unsafe {
        let gw = *global;
        let gh = if dims > 1 { *global.add(1) } else { 1 };
        (gw, gh, &*k)
    };
    let ret = run_kernel(kern, gw, gh);
    set_event(event);
    ret
}

#[no_mangle]
pub unsafe extern "C" fn clEnqueueCopyBuffer(
    _q: *mut _cl_command_queue,
    src: *mut _cl_mem,
    dst: *mut _cl_mem,
    src_offset: usize,
    dst_offset: usize,
    size: usize,
    _num_wait: cl_uint,
    _wait_list: *const *mut _cl_event,
    event: *mut *mut _cl_event,
) -> cl_int {
    if src.is_null() || dst.is_null() {
        return CL_INVALID_MEM_OBJECT;
    }
    // SAFETY: src and dst are non-null cl_mem handles.
    let (s, d) = unsafe { (&*src, &*dst) };
    if s.base.is_null() || d.base.is_null() {
        return CL_INVALID_MEM_OBJECT;
    }
    if src_offset.saturating_add(size) > s.size || dst_offset.saturating_add(size) > d.size {
        return CL_INVALID_VALUE;
    }
    // SAFETY: Bounds checked against s.size and d.size.
    unsafe {
        ptr::copy(s.base.add(src_offset), d.base.add(dst_offset), size);
    }
    set_event(event);
    CL_SUCCESS
}

#[no_mangle]
pub unsafe extern "C" fn clEnqueueReadBuffer(
    _q: *mut _cl_command_queue,
    buffer: *mut _cl_mem,
    _blocking: cl_bool,
    offset: usize,
    size: usize,
    dst_ptr: *mut c_void,
    _num_wait: cl_uint,
    _wait_list: *const *mut _cl_event,
    event: *mut *mut _cl_event,
) -> cl_int {
    if buffer.is_null() {
        return CL_INVALID_MEM_OBJECT;
    }
    // SAFETY: buffer is non-null.
    let b = unsafe { &*buffer };
    if b.base.is_null() {
        return CL_INVALID_MEM_OBJECT;
    }
    if dst_ptr.is_null() || offset.saturating_add(size) > b.size {
        return CL_INVALID_VALUE;
    }
    // SAFETY: Bounds checked against b.size; caller guarantees dst_ptr is writable for size bytes.
    unsafe {
        ptr::copy_nonoverlapping(b.base.add(offset), dst_ptr.cast::<u8>(), size);
    }
    set_event(event);
    CL_SUCCESS
}

#[no_mangle]
pub unsafe extern "C" fn clEnqueueWriteBuffer(
    _q: *mut _cl_command_queue,
    buffer: *mut _cl_mem,
    _blocking: cl_bool,
    offset: usize,
    size: usize,
    src_ptr: *const c_void,
    _num_wait: cl_uint,
    _wait_list: *const *mut _cl_event,
    event: *mut *mut _cl_event,
) -> cl_int {
    if buffer.is_null() {
        return CL_INVALID_MEM_OBJECT;
    }
    // SAFETY: buffer is non-null.
    let b = unsafe { &*buffer };
    if b.base.is_null() {
        return CL_INVALID_MEM_OBJECT;
    }
    if src_ptr.is_null() || offset.saturating_add(size) > b.size {
        return CL_INVALID_VALUE;
    }
    // SAFETY: Bounds checked against b.size; caller guarantees src_ptr is readable for size bytes.
    unsafe {
        ptr::copy_nonoverlapping(src_ptr.cast::<u8>(), b.base.add(offset), size);
    }
    set_event(event);
    CL_SUCCESS
}

#[no_mangle]
pub unsafe extern "C" fn clEnqueueMapImage(
    _q: *mut _cl_command_queue,
    image: *mut _cl_mem,
    _blocking: cl_bool,
    _map_flags: cl_map_flags,
    origin: *const usize,
    _region: *const usize,
    image_row_pitch: *mut usize,
    image_slice_pitch: *mut usize,
    _num_wait: cl_uint,
    _wait_list: *const *mut _cl_event,
    event: *mut *mut _cl_event,
    err: *mut cl_int,
) -> *mut c_void {
    if image.is_null() {
        if !err.is_null() {
            // SAFETY: Caller provided a valid err pointer.
            unsafe {
                *err = CL_INVALID_MEM_OBJECT;
            }
        }
        return ptr::null_mut();
    }
    // SAFETY: image is non-null.
    let img = unsafe { &*image };
    if img.base.is_null() {
        if !err.is_null() {
            // SAFETY: Caller provided a valid err pointer.
            unsafe {
                *err = CL_INVALID_MEM_OBJECT;
            }
        }
        return ptr::null_mut();
    }
    let (x, y) = if !origin.is_null() {
        // SAFETY: OpenCL origin is a 3-element size_t array.
        unsafe { (*origin, *origin.add(1)) }
    } else {
        (0, 0)
    };
    if !image_row_pitch.is_null() {
        // SAFETY: Caller provided a valid image_row_pitch output pointer.
        unsafe {
            *image_row_pitch = img.row_pitch;
        }
    }
    if !image_slice_pitch.is_null() {
        let h = if img.slice_height != 0 {
            img.slice_height
        } else {
            img.height
        };
        // SAFETY: Caller provided a valid image_slice_pitch output pointer.
        unsafe {
            *image_slice_pitch = img.row_pitch * h;
        }
    }
    set_event(event);
    if !err.is_null() {
        // SAFETY: Caller provided a valid err pointer.
        unsafe {
            *err = CL_SUCCESS;
        }
    }
    let off = y * img.row_pitch + x * img.channels * img.channel_bytes;
    // SAFETY: Returning pointer into the mapped image buffer at origin (x, y).
    unsafe { img.base.add(off) }.cast::<c_void>()
}

#[no_mangle]
pub unsafe extern "C" fn clEnqueueUnmapMemObject(
    _q: *mut _cl_command_queue,
    memobj: *mut _cl_mem,
    _mapped_ptr: *mut c_void,
    _num_wait: cl_uint,
    _wait_list: *const *mut _cl_event,
    event: *mut *mut _cl_event,
) -> cl_int {
    if memobj.is_null() {
        return CL_INVALID_MEM_OBJECT;
    }
    set_event(event);
    CL_SUCCESS
}

#[no_mangle]
pub unsafe extern "C" fn clEnqueueSVMMap(
    _q: *mut _cl_command_queue,
    _blocking: cl_bool,
    _flags: cl_map_flags,
    _svm_ptr: *mut c_void,
    _size: usize,
    _num_wait: cl_uint,
    _wait_list: *const *mut _cl_event,
    event: *mut *mut _cl_event,
) -> cl_int {
    set_event(event);
    CL_SUCCESS
}

#[no_mangle]
pub unsafe extern "C" fn clEnqueueSVMUnmap(
    _q: *mut _cl_command_queue,
    _svm_ptr: *mut c_void,
    _num_wait: cl_uint,
    _wait_list: *const *mut _cl_event,
    event: *mut *mut _cl_event,
) -> cl_int {
    set_event(event);
    CL_SUCCESS
}

#[no_mangle]
pub unsafe extern "C" fn clFlush(_q: *mut _cl_command_queue) -> cl_int {
    CL_SUCCESS
}

#[no_mangle]
pub unsafe extern "C" fn clFinish(_q: *mut _cl_command_queue) -> cl_int {
    CL_SUCCESS
}

#[no_mangle]
pub unsafe extern "C" fn clWaitForEvents(
    _num_events: cl_uint,
    _event_list: *const *mut _cl_event,
) -> cl_int {
    CL_SUCCESS
}

#[no_mangle]
pub unsafe extern "C" fn clReleaseEvent(e: *mut _cl_event) -> cl_int {
    if e.is_null() {
        return CL_INVALID_EVENT;
    }
    // SAFETY: e was allocated by Box::into_raw in set_event.
    if unsafe { (*e).refs.fetch_sub(1, Ordering::AcqRel) } == 1 {
        // SAFETY: Last reference dropped; reclaim Box.
        unsafe {
            drop(Box::from_raw(e));
        }
    }
    CL_SUCCESS
}

#[no_mangle]
pub unsafe extern "C" fn clGetEventProfilingInfo(
    _event: *mut _cl_event,
    _param: cl_profiling_info,
    value_size: usize,
    value: *mut c_void,
    size_ret: *mut usize,
) -> cl_int {
    if !value.is_null() {
        // SAFETY: Caller guarantees value is writable for value_size bytes.
        unsafe {
            ptr::write_bytes(value.cast::<u8>(), 0, value_size);
        }
    }
    if !size_ret.is_null() {
        // SAFETY: Caller provided a valid size_ret pointer.
        unsafe {
            *size_ret = std::mem::size_of::<c_ulong>();
        }
    }
    CL_SUCCESS
}
