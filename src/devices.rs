//! Capture-device enumeration and default-device switching (Windows Core Audio).

#![allow(non_snake_case)] // COM method names mirror the Windows headers

use std::ffi::c_void;

use windows::{
    Win32::{
        Devices::FunctionDiscovery::PKEY_Device_FriendlyName,
        Media::Audio::{
            Endpoints::IAudioEndpointVolume,
            DEVICE_STATE_ACTIVE, EDataFlow, ERole, IMMDeviceEnumerator, MMDeviceEnumerator, eCapture, eRender,
            eCommunications, eConsole, eMultimedia,
        },
        System::Com::{
            CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, STGM_READ,
        },
        System::Com::StructuredStorage::PropVariantToStringAlloc,
    },
    core::{GUID, HRESULT, PCWSTR, Result, interface},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mic {
    pub id: String,
    pub name: String,
}

pub fn init_com() {
    unsafe {
        // S_FALSE (already initialised) is fine; ignore the result.
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

fn enumerator() -> Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

/// All currently *active* capture endpoints.
pub fn list_capture() -> Result<Vec<Mic>> {
    list(eCapture)
}

/// All currently *active* playback endpoints (speakers, headphones).
pub fn list_render() -> Result<Vec<Mic>> {
    list(eRender)
}

/// Endpoint id of the default playback device.
pub fn default_render_id() -> Option<String> {
    render_id_for(eConsole)
}

/// The default playback device of each role (console, multimedia, communications). They can differ,
/// e.g. calls on the speakers while everything else is on the headset.
pub fn default_render_ids() -> [Option<String>; 3] {
    [eConsole, eMultimedia, eCommunications].map(render_id_for)
}

fn render_id_for(role: ERole) -> Option<String> {
    unsafe {
        let dev = enumerator().ok()?.GetDefaultAudioEndpoint(eRender, role).ok()?;
        dev.GetId().ok()?.to_string().ok()
    }
}

fn list(flow: EDataFlow) -> Result<Vec<Mic>> {
    unsafe {
        let en = enumerator()?;
        let coll = en.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)?;
        let mut out = Vec::new();
        for i in 0..coll.GetCount()? {
            let dev = coll.Item(i)?;
            let id = dev.GetId()?.to_string()?;
            let store = dev.OpenPropertyStore(STGM_READ)?;
            let pv = store.GetValue(&PKEY_Device_FriendlyName)?;
            let name = PropVariantToStringAlloc(&pv)?.to_string()?;
            out.push(Mic { id, name });
        }
        Ok(out)
    }
}

/// Endpoint id of the default capture device for a role (Console role is used as "the" default).
pub fn default_capture_id() -> Option<String> {
    unsafe {
        let dev = enumerator().ok()?.GetDefaultAudioEndpoint(eCapture, eConsole).ok()?;
        dev.GetId().ok()?.to_string().ok()
    }
}

// Undocumented but stable since Windows 7; used by every default-device switcher.
#[interface("f8679f50-850a-41cf-9c72-430f290290c8")]
unsafe trait IPolicyConfig: windows::core::IUnknown {
    fn GetMixFormat(&self, a: PCWSTR, b: *mut *mut c_void) -> HRESULT;
    fn GetDeviceFormat(&self, a: PCWSTR, b: i32, c: *mut *mut c_void) -> HRESULT;
    fn ResetDeviceFormat(&self, a: PCWSTR) -> HRESULT;
    fn SetDeviceFormat(&self, a: PCWSTR, b: *mut c_void, c: *mut c_void) -> HRESULT;
    fn GetProcessingPeriod(&self, a: PCWSTR, b: i32, c: *mut i64, d: *mut i64) -> HRESULT;
    fn SetProcessingPeriod(&self, a: PCWSTR, b: *mut i64) -> HRESULT;
    fn GetShareMode(&self, a: PCWSTR, b: *mut c_void) -> HRESULT;
    fn SetShareMode(&self, a: PCWSTR, b: *mut c_void) -> HRESULT;
    fn GetPropertyValue(&self, a: PCWSTR, b: i32, c: *const c_void, d: *mut c_void) -> HRESULT;
    fn SetPropertyValue(&self, a: PCWSTR, b: i32, c: *const c_void, d: *const c_void) -> HRESULT;
    fn SetDefaultEndpoint(&self, a: PCWSTR, role: ERole) -> HRESULT;
    fn SetEndpointVisibility(&self, a: PCWSTR, b: i32) -> HRESULT;
}

const CLSID_POLICY_CONFIG_CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

/// Make `id` the default capture device for Console, Multimedia *and* Communications.
pub fn set_default_capture(id: &str) -> Result<()> {
    unsafe {
        let policy: IPolicyConfig = CoCreateInstance(&CLSID_POLICY_CONFIG_CLIENT, None, CLSCTX_ALL)?;
        let wide: Vec<u16> = id.encode_utf16().chain(Some(0)).collect();
        for role in [eConsole, eMultimedia, eCommunications] {
            policy.SetDefaultEndpoint(PCWSTR(wide.as_ptr()), role).ok()?;
        }
        Ok(())
    }
}

/// Current master volume (0..=100) of a capture endpoint, or None when it is not available.
pub fn capture_volume(id: &str) -> Option<u8> {
    unsafe {
        let dev = enumerator().ok()?.GetDevice(PCWSTR(id.encode_utf16().chain(Some(0)).collect::<Vec<u16>>().as_ptr())).ok()?;
        let v: IAudioEndpointVolume = dev.Activate(CLSCTX_ALL, None).ok()?;
        Some((v.GetMasterVolumeLevelScalar().ok()? * 100.0).round() as u8)
    }
}

/// Set the master volume (0..=100) of a capture endpoint.
pub fn set_capture_volume(id: &str, pct: u8) -> Result<()> {
    unsafe {
        let wide: Vec<u16> = id.encode_utf16().chain(Some(0)).collect();
        let dev = enumerator()?.GetDevice(PCWSTR(wide.as_ptr()))?;
        let v: IAudioEndpointVolume = dev.Activate(CLSCTX_ALL, None)?;
        v.SetMasterVolumeLevelScalar(f32::from(pct.min(100)) / 100.0, std::ptr::null())
    }
}
