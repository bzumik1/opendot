use crate::api::{Outcome, Stop};
use crate::core::improv::{self, Gatt, Limits, Notification};
use btleplug::api::{
    Central, Characteristic, Manager as _, Peripheral as _, ScanFilter, WriteType,
};
use btleplug::platform::{Adapter, Manager, Peripheral};
use futures_lite::StreamExt;
use std::pin::Pin;
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;
use uuid::Uuid;

type Notifications =
    Pin<Box<dyn futures_lite::Stream<Item = btleplug::api::ValueNotification> + Send>>;

pub struct BleGatt {
    runtime: Runtime,
    peripheral: Peripheral,
    characteristics: Vec<Characteristic>,
    notifications: Option<Notifications>,
}

fn fail(error: impl std::fmt::Display) -> Stop {
    Stop::new("E_WIFI", format!("Bluetooth failed: {error}"))
}

fn parse(uuid: &str) -> Uuid {
    Uuid::parse_str(uuid).unwrap_or_default()
}

pub fn connect(limits: &Limits, on_state: &mut dyn FnMut(&str)) -> Outcome<BleGatt> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_time()
        .build()
        .map_err(fail)?;
    let wait = limits.connect;
    let (peripheral, characteristics, name) = runtime.block_on(async {
        let manager = Manager::new().await.map_err(fail)?;
        let adapters: Vec<Adapter> = manager.adapters().await.map_err(fail)?;
        let adapter = adapters
            .into_iter()
            .next()
            .ok_or_else(|| Stop::new("E_WIFI", "This computer has no Bluetooth adapter that can be used."))?;
        let service = parse(improv::SERVICE);
        adapter
            .start_scan(ScanFilter { services: vec![service] })
            .await
            .map_err(fail)?;
        let started = Instant::now();
        let mut found: Vec<(Peripheral, String)> = Vec::new();
        while started.elapsed() < wait && found.len() < 2 {
            tokio::time::sleep(Duration::from_millis(500)).await;
            for peripheral in adapter.peripherals().await.map_err(fail)? {
                let name = peripheral
                    .properties()
                    .await
                    .ok()
                    .flatten()
                    .filter(|properties| properties.services.contains(&service))
                    .and_then(|properties| improv::device_name(properties.local_name.as_deref()));
                if let Some(name) = name
                    && !found.iter().any(|(known, _)| known.id() == peripheral.id())
                {
                    found.push((peripheral, name));
                }
            }
            if found.len() == 1 && started.elapsed() > Duration::from_secs(5) {
                break;
            }
        }
        let _ = adapter.stop_scan().await;
        let (peripheral, name) = match found.len() {
            0 => {
                return Err(Stop::new(
                    "E_WIFI",
                    "No Echo whose name starts with OpenDot was found by Bluetooth. Come closer and try again.",
                ));
            }
            1 => found.remove(0),
            _ => {
                return Err(Stop::new(
                    "E_WIFI",
                    "More than one OpenDot Echo offers the Wi-Fi setup service. Switch the others off and try again.",
                ));
            }
        };
        peripheral.connect().await.map_err(fail)?;
        peripheral.discover_services().await.map_err(fail)?;
        let characteristics = peripheral.characteristics().into_iter().collect::<Vec<_>>();
        Ok::<_, Stop>((peripheral, characteristics, name))
    })?;
    on_state(&format!("device:{name}"));
    Ok(BleGatt {
        runtime,
        peripheral,
        characteristics,
        notifications: None,
    })
}

impl BleGatt {
    fn find(&self, uuid: &str) -> Outcome<Characteristic> {
        let wanted = parse(uuid);
        self.characteristics
            .iter()
            .find(|characteristic| characteristic.uuid == wanted)
            .cloned()
            .ok_or_else(|| {
                Stop::new(
                    "E_WIFI",
                    "The Echo does not offer the expected Wi-Fi setup service.",
                )
            })
    }
}

impl Gatt for BleGatt {
    fn subscribe(&mut self, uuid: &'static str) -> Outcome<()> {
        let characteristic = self.find(uuid)?;
        self.runtime
            .block_on(self.peripheral.subscribe(&characteristic))
            .map_err(fail)?;
        if self.notifications.is_none() {
            let stream = self
                .runtime
                .block_on(self.peripheral.notifications())
                .map_err(fail)?;
            self.notifications = Some(stream);
        }
        Ok(())
    }

    fn read(&mut self, uuid: &'static str) -> Outcome<Vec<u8>> {
        let characteristic = self.find(uuid)?;
        self.runtime
            .block_on(self.peripheral.read(&characteristic))
            .map_err(fail)
    }

    fn write(&mut self, uuid: &'static str, data: &[u8]) -> Outcome<()> {
        let characteristic = self.find(uuid)?;
        self.runtime
            .block_on(
                self.peripheral
                    .write(&characteristic, data, WriteType::WithResponse),
            )
            .map_err(fail)
    }

    fn next(&mut self, limit: Duration) -> Outcome<Option<Notification>> {
        let Some(stream) = self.notifications.as_mut() else {
            return Ok(None);
        };
        let known = [
            improv::STATE,
            improv::ERROR,
            improv::RESULT,
            improv::COMMAND,
        ];
        let started = Instant::now();
        loop {
            let left = limit.saturating_sub(started.elapsed());
            let item = self
                .runtime
                .block_on(tokio::time::timeout(left, stream.next()));
            match item {
                Err(_) => return Ok(None),
                Ok(None) => {
                    return Err(Stop::new(
                        "E_WIFI",
                        "The Bluetooth connection to the Echo was lost.",
                    ));
                }
                Ok(Some(value)) => {
                    if let Some(uuid) = known
                        .iter()
                        .find(|candidate| parse(candidate) == value.uuid)
                    {
                        return Ok(Some(Notification {
                            uuid,
                            data: value.value,
                        }));
                    }
                }
            }
        }
    }
}

impl Drop for BleGatt {
    fn drop(&mut self) {
        let _ = self.runtime.block_on(self.peripheral.disconnect());
    }
}
