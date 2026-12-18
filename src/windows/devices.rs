use cpal::traits::{DeviceTrait, HostTrait};
use std::io;

// Called only on the initialized exclusive owner. No COM pointers cross threads.
pub(crate) fn native_render(id: &str) -> io::Result<windows::Win32::Media::Audio::IMMDevice> {
    use windows::Win32::{Media::Audio::*, System::Com::*};
    // SAFETY: COM is active on this thread. GetId transfers a task-allocated string.
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        if id == "default" {
            return Ok(enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?);
        }
        let raw = id
            .strip_prefix("wasapi:")
            .ok_or_else(|| io::Error::other("Expected wasapi: endpoint ID"))?;
        let endpoints = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        for i in 0..endpoints.GetCount()? {
            let device = endpoints.Item(i)?;
            let name = device.GetId()?;
            let matches = name.as_wide().iter().copied().eq(raw.encode_utf16());
            CoTaskMemFree(Some(name.0.cast()));
            if matches {
                return Ok(device);
            }
        }
    }
    Err(io::Error::other("Pinned WASAPI output unavailable"))
}

pub fn outputs() -> Vec<crate::app::events::MockDevice> {
    use crate::app::events::MockDevice;
    let host = cpal::default_host();
    let mut list = vec![MockDevice {
        id: "default".into(),
        name: "System default".into(),
        status: "follow Windows",
        available: true,
    }];
    if let Ok(devices) = host.output_devices() {
        for device in devices {
            if let Ok(id) = device.id() {
                list.push(MockDevice {
                    id: id.to_string(),
                    name: name(&device),
                    status: "connected",
                    available: true,
                });
            }
        }
    }
    list
}

pub fn list() -> io::Result<()> {
    let host = cpal::default_host();
    let default = host.default_output_device().and_then(|d| d.id().ok());
    for device in host.output_devices().map_err(io::Error::other)? {
        let Ok(id) = device.id() else { continue };
        let label = name(&device);
        let mark = if Some(&id) == default.as_ref() {
            "*"
        } else {
            " "
        };
        println!("{mark} {id}  {label}");
    }
    Ok(())
}

pub fn name(device: &cpal::Device) -> String {
    device
        .description()
        .map(|d| d.name().chars().filter(|c| !c.is_control()).collect())
        .unwrap_or_else(|_| "Unnamed output".into())
}

pub fn select(id: &str) -> io::Result<cpal::Device> {
    let host = cpal::default_host();
    if id == "default" {
        return host
            .default_output_device()
            .ok_or_else(|| io::Error::other("No default WASAPI output"));
    }
    host.output_devices()
        .map_err(io::Error::other)?
        .find(|d| d.id().is_ok_and(|v| v.to_string() == id))
        .ok_or_else(|| {
            io::Error::other(
                "Pinned WASAPI output unavailable. Use --list-outputs or --output default",
            )
        })
}
