use cpal::traits::{DeviceTrait, HostTrait};
use std::io;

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
