//! VST 2.4 High-Performance Audio Plugin Host for ResonaAPO & Equalizer FD CRAFT
//! Loads 64-bit VST 2.4 DLLs and executes processReplacing in real-time.

use std::ffi::c_void;
use std::path::Path;

#[repr(C)]
pub struct AEffect {
    pub magic: i32,           // 'VstP' (0x56737450)
    pub _pad0: i32,
    pub dispatcher: extern "C" fn(*mut AEffect, i32, i32, isize, *mut c_void, f32) -> isize,
    pub process: *mut c_void, // Deprecated
    pub set_parameter: extern "C" fn(*mut AEffect, i32, f32),
    pub get_parameter: extern "C" fn(*mut AEffect, i32) -> f32,
    pub num_programs: i32,
    pub num_params: i32,
    pub num_inputs: i32,
    pub num_outputs: i32,
    pub flags: i32,
    pub _pad1: i32,
    pub resvd1: usize,
    pub resvd2: usize,
    pub initial_delay: i32,
    pub real_qualities: i32,
    pub off_qualities: i32,
    pub io_ratio: f32,
    pub object: *mut c_void,
    pub user: *mut c_void,
    pub unique_id: i32,
    pub version: i32,
    pub process_replacing: extern "C" fn(*mut AEffect, *const *const f32, *const *mut f32, i32),
    pub process_double_replacing: *mut c_void,
    pub future: [u8; 56],
}

type HostCallback = extern "C" fn(*mut c_void, i32, i32, isize, *mut c_void, f32) -> isize;
type VstPluginMainFn = extern "C" fn(HostCallback) -> *mut AEffect;

extern "C" fn default_host_callback(
    _effect: *mut c_void,
    opcode: i32,
    _index: i32,
    _value: isize,
    _ptr: *mut c_void,
    _opt: f32,
) -> isize {
    // audioMasterVersion = 1
    if opcode == 1 {
        return 2400;
    }
    0
}

#[cfg(windows)]
extern "system" {
    fn LoadLibraryW(lpLibFileName: *const u16) -> *mut c_void;
    fn GetProcAddress(hModule: *mut c_void, lpProcName: *const u8) -> *mut c_void;
    fn FreeLibrary(hModule: *mut c_void) -> i32;
}

pub struct VstPluginInstance {
    hmodule: *mut c_void,
    pub effect: *mut AEffect,
    pub library_path: String,
    pub vst_id: String,
    pub enabled: bool,
    pub sample_rate: f32,
    pub num_inputs: usize,
    pub num_outputs: usize,
    temp_in: Vec<Vec<f32>>,
    temp_out: Vec<Vec<f32>>,
    in_ptrs: Vec<*const f32>,
    out_ptrs: Vec<*mut f32>,
}

unsafe impl Send for VstPluginInstance {}
unsafe impl Sync for VstPluginInstance {}

impl VstPluginInstance {
    pub fn load(dll_path: &str, sample_rate: f32, block_size: usize) -> Result<Self, String> {
        #[cfg(not(windows))]
        {
            return Err("VST hosting is only supported on Windows".to_string());
        }

        #[cfg(windows)]
        {
            if !Path::new(dll_path).exists() {
                return Err(format!("VST plugin DLL not found: {}", dll_path));
            }

            let path_w: Vec<u16> = dll_path.encode_utf16().chain(std::iter::once(0)).collect();
            let hmodule = unsafe { LoadLibraryW(path_w.as_ptr()) };
            if hmodule.is_null() {
                return Err(format!("Failed to load VST DLL '{}'", dll_path));
            }

            // Look up entry point: VSTPluginMain or main
            let main_fn_ptr = unsafe {
                let p = GetProcAddress(hmodule, b"VSTPluginMain\0".as_ptr());
                if !p.is_null() {
                    p
                } else {
                    GetProcAddress(hmodule, b"main\0".as_ptr())
                }
            };

            if main_fn_ptr.is_null() {
                unsafe { FreeLibrary(hmodule) };
                return Err(format!("Entry point VSTPluginMain not found in '{}'", dll_path));
            }

            let main_fn: VstPluginMainFn = unsafe { std::mem::transmute(main_fn_ptr) };
            let effect = main_fn(default_host_callback);

            if effect.is_null() {
                unsafe { FreeLibrary(hmodule) };
                return Err(format!("VSTPluginMain returned NULL for '{}'", dll_path));
            }

            unsafe {
                if (*effect).magic != 0x56737450 {
                    // 'VstP'
                    FreeLibrary(hmodule);
                    return Err(format!("Invalid VST magic in '{}'", dll_path));
                }

                let disp = (*effect).dispatcher;
                // effSetSampleRate = 10
                disp(effect, 10, 0, 0, std::ptr::null_mut(), sample_rate);
                // effSetBlockSize = 11
                disp(effect, 11, 0, block_size as isize, std::ptr::null_mut(), 0.0);
                // effMainsChanged = 12 (1 = start)
                disp(effect, 12, 0, 1, std::ptr::null_mut(), 0.0);
            }

            let num_inputs = unsafe { (*effect).num_inputs.max(1) as usize };
            let num_outputs = unsafe { (*effect).num_outputs.max(1) as usize };

            let mut temp_in = Vec::with_capacity(num_inputs);
            for _ in 0..num_inputs {
                temp_in.push(vec![0.0f32; block_size.max(4096)]);
            }

            let mut temp_out = Vec::with_capacity(num_outputs);
            for _ in 0..num_outputs {
                temp_out.push(vec![0.0f32; block_size.max(4096)]);
            }

            let in_ptrs = vec![std::ptr::null(); num_inputs];
            let out_ptrs = vec![std::ptr::null_mut(); num_outputs];

            Ok(Self {
                hmodule,
                effect,
                library_path: dll_path.to_string(),
                vst_id: String::new(),
                enabled: true,
                sample_rate,
                num_inputs,
                num_outputs,
                temp_in,
                temp_out,
                in_ptrs,
                out_ptrs,
            })
        }
    }

    pub fn set_parameter(&mut self, index: i32, value: f32) {
        if !self.effect.is_null() {
            let val = value.max(0.0);
            unsafe {
                ((*self.effect).set_parameter)(self.effect, index, val);
            }
        }
    }

    pub fn get_parameter(&self, index: i32) -> f32 {
        if !self.effect.is_null() {
            unsafe { ((*self.effect).get_parameter)(self.effect, index) }
        } else {
            0.0
        }
    }

    pub fn apply_json_params(&mut self, vst_id: &str, params: &serde_json::Value) {
        self.vst_id = vst_id.to_string();
        let map = match params.as_object() {
            Some(m) => m,
            None => return,
        };

        match vst_id.to_lowercase().as_str() {
            "reacomp" => {
                // [0] Thresh (-60..0 dB) -> linear amplitude ratio
                if let Some(t) = map.get("thresh").and_then(|v| v.as_f64()) {
                    let norm = 10.0f32.powf((t as f32) / 20.0);
                    self.set_parameter(0, norm);
                }
                // [1] Ratio (1..20:1) -> (ratio - 1.0) / 100.0
                if let Some(r) = map.get("ratio").and_then(|v| v.as_f64()) {
                    let norm = ((r - 1.0) / 100.0) as f32;
                    self.set_parameter(1, norm);
                }
                // [2] Attack (0..500 ms) -> ms / 500.0
                if let Some(a) = map.get("attack").and_then(|v| v.as_f64()) {
                    let norm = (a / 500.0) as f32;
                    self.set_parameter(2, norm);
                }
                // [3] Release (0..5000 ms) -> ms / 5000.0
                if let Some(rel) = map.get("release").and_then(|v| v.as_f64()) {
                    let norm = (rel / 5000.0) as f32;
                    self.set_parameter(3, norm);
                }
                // [14] Knee (0..24 dB) -> knee / 24.0
                if let Some(k) = map.get("knee").and_then(|v| v.as_f64()) {
                    let norm = (k / 24.0) as f32;
                    self.set_parameter(14, norm);
                }
                // [11] Wet / Makeup (0..24 dB) -> linear amplitude ratio
                if let Some(m) = map.get("makeup").and_then(|v| v.as_f64()) {
                    let norm = 10.0f32.powf((m as f32) / 20.0);
                    self.set_parameter(11, norm);
                }
            }
            "reagate" => {
                // [0] Thresh (-60..0 dB) -> linear amplitude ratio
                if let Some(t) = map.get("thresh").and_then(|v| v.as_f64()) {
                    let norm = 10.0f32.powf((t as f32) / 20.0);
                    self.set_parameter(0, norm);
                }
                // [1] Attack (0..500 ms) -> ms / 500.0
                if let Some(a) = map.get("attack").and_then(|v| v.as_f64()) {
                    let norm = (a / 500.0) as f32;
                    self.set_parameter(1, norm);
                }
                // [2] Release (0..5000 ms) -> ms / 5000.0
                if let Some(rel) = map.get("release").and_then(|v| v.as_f64()) {
                    let norm = (rel / 5000.0) as f32;
                    self.set_parameter(2, norm);
                }
                // [3] Pre-open (0..250 ms) -> ms / 250.0
                if let Some(po) = map.get("preopen").and_then(|v| v.as_f64()) {
                    let norm = (po / 250.0) as f32;
                    self.set_parameter(3, norm);
                }
                // [4] Hold (0..1000 ms) -> ms / 1000.0
                if let Some(h) = map.get("hold").and_then(|v| v.as_f64()) {
                    let norm = (h / 1000.0) as f32;
                    self.set_parameter(4, norm);
                }
            }
            "readelay" => {
                // [0] Wet
                if let Some(mix) = map.get("mix").and_then(|v| v.as_f64()) {
                    self.set_parameter(0, (mix / 100.0) as f32);
                }
                // [3] Length (0..5000 ms)
                if let Some(t) = map.get("time").and_then(|v| v.as_f64()) {
                    self.set_parameter(3, (t / 5000.0) as f32);
                }
                // [5] Feedback
                if let Some(fb) = map.get("feedback").and_then(|v| v.as_f64()) {
                    self.set_parameter(5, (fb / 100.0) as f32);
                }
                // [6] Lowpass
                if let Some(lp) = map.get("lowpass").and_then(|v| v.as_f64()) {
                    self.set_parameter(6, (lp / 20000.0) as f32);
                }
            }
            "reafir" => {
                self.set_parameter(1, 2.0 / 4.0); // Subtract mode
                if let Some(red) = map.get("reduction").and_then(|v| v.as_f64()) {
                    let norm = 10.0f32.powf((red as f32) / 20.0);
                    self.set_parameter(4, norm);
                }
                if let Some(fl) = map.get("floor").and_then(|v| v.as_f64()) {
                    let norm = 10.0f32.powf((fl as f32) / 20.0);
                    self.set_parameter(2, norm);
                }
            }
            "reaxcomp" => {
                if let Some(t) = map.get("lowthresh").and_then(|v| v.as_f64()) {
                    self.set_parameter(2, 10.0f32.powf((t as f32) / 20.0));
                }
                if let Some(r) = map.get("lowratio").and_then(|v| v.as_f64()) {
                    self.set_parameter(3, ((r - 1.0) / 100.0) as f32);
                }
                if let Some(t) = map.get("midthresh").and_then(|v| v.as_f64()) {
                    self.set_parameter(14, 10.0f32.powf((t as f32) / 20.0));
                }
                if let Some(r) = map.get("midratio").and_then(|v| v.as_f64()) {
                    self.set_parameter(15, ((r - 1.0) / 100.0) as f32);
                }
                if let Some(m) = map.get("overallmakeup").and_then(|v| v.as_f64()) {
                    self.set_parameter(8, 1.0);
                    self.set_parameter(1, 10.0f32.powf((m as f32) / 20.0));
                }
            }
            _ => {
                // Generic numeric mapping
                for (k, v) in map {
                    if let Ok(idx) = k.parse::<i32>() {
                        if let Some(val) = v.as_f64() {
                            self.set_parameter(idx, val as f32);
                        }
                    }
                }
            }
        }
    }

    /// Process in-place interleaved float audio buffer
    pub fn process_interleaved(&mut self, buffer: &mut [f32], channels: usize, num_frames: usize) {
        if !self.enabled || self.effect.is_null() || num_frames == 0 {
            return;
        }

        let needed_inputs = self.num_inputs;
        let needed_outputs = self.num_outputs;

        // Ensure temp buffers are sized and update pointers only if resized
        let mut ptrs_dirty = false;
        for buf in &mut self.temp_in {
            if buf.len() < num_frames {
                buf.resize(num_frames, 0.0);
                ptrs_dirty = true;
            }
        }
        for buf in &mut self.temp_out {
            if buf.len() < num_frames {
                buf.resize(num_frames, 0.0);
                ptrs_dirty = true;
            }
        }

        // 1. Deinterleave input channels (fast path for stereo & mono)
        if channels == 2 && needed_inputs == 2 {
            let (in0_all, in1_all) = self.temp_in.split_at_mut(1);
            let dst0 = &mut in0_all[0][..num_frames];
            let dst1 = &mut in1_all[0][..num_frames];
            for ((l_out, r_out), lr) in dst0.iter_mut().zip(dst1.iter_mut()).zip(buffer[..num_frames * 2].chunks_exact(2)) {
                *l_out = lr[0];
                *r_out = lr[1];
            }
        } else {
            for c in 0..needed_inputs {
                let dst_slice = &mut self.temp_in[c][..num_frames];
                if c < channels {
                    for (dst, frame) in dst_slice.iter_mut().zip(buffer[..num_frames * channels].chunks_exact(channels)) {
                        *dst = frame[c];
                    }
                } else if channels == 1 && c == 1 {
                    dst_slice.copy_from_slice(&buffer[..num_frames]);
                } else {
                    dst_slice.fill(0.0);
                }
            }
        }

        // 2. Prepare pointers
        if ptrs_dirty || self.in_ptrs[0].is_null() {
            for c in 0..needed_inputs {
                self.in_ptrs[c] = self.temp_in[c].as_ptr();
            }
            for c in 0..needed_outputs {
                self.out_ptrs[c] = self.temp_out[c].as_mut_ptr();
            }
        }

        // 3. Execute VST processReplacing
        unsafe {
            let proc_fn = (*self.effect).process_replacing;
            proc_fn(
                self.effect,
                self.in_ptrs.as_ptr(),
                self.out_ptrs.as_mut_ptr(),
                num_frames as i32,
            );
        }

        // 4. Re-interleave output channels back into buffer with NaN/inf sanitization
        if channels == 2 && needed_outputs >= 2 {
            let src0 = &self.temp_out[0][..num_frames];
            let src1 = &self.temp_out[1][..num_frames];
            for (lr, (&v0, &v1)) in buffer[..num_frames * 2].chunks_exact_mut(2).zip(src0.iter().zip(src1.iter())) {
                lr[0] = if v0.is_finite() { v0.clamp(-1.0, 1.0) } else { 0.0 };
                lr[1] = if v1.is_finite() { v1.clamp(-1.0, 1.0) } else { 0.0 };
            }
        } else {
            for (f, frame) in buffer[..num_frames * channels].chunks_exact_mut(channels).enumerate() {
                for c in 0..channels {
                    let out_c = if c < needed_outputs { c } else { 0 };
                    let val = self.temp_out[out_c][f];
                    frame[c] = if val.is_finite() {
                        val.clamp(-1.0, 1.0)
                    } else {
                        0.0
                    };
                }
            }
        }
    }
}

impl Drop for VstPluginInstance {
    fn drop(&mut self) {
        if !self.effect.is_null() {
            unsafe {
                let disp = (*self.effect).dispatcher;
                // effMainsChanged = 12 (0 = stop)
                disp(self.effect, 12, 0, 0, std::ptr::null_mut(), 0.0);
                // effClose = 2
                disp(self.effect, 2, 0, 0, std::ptr::null_mut(), 0.0);
            }
            self.effect = std::ptr::null_mut();
        }

        #[cfg(windows)]
        if !self.hmodule.is_null() {
            unsafe {
                FreeLibrary(self.hmodule);
            }
            self.hmodule = std::ptr::null_mut();
        }
    }
}
