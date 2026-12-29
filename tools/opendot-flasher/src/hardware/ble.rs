use crate::api::{Outcome, Stop};
use crate::core::improv::{self, Gatt, Limits, Nearby, Notification};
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

fn within<F: Future>(runtime: &Runtime, limit: Duration, work: F) -> Option<F::Output> {
    runtime.block_on(async { tokio::time::timeout(limit, work).await.ok() })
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
    let service = parse(improv::SERVICE);
    let adapter = runtime.block_on(async {
        let manager = Manager::new().await.map_err(fail)?;
        let adapters: Vec<Adapter> = manager.adapters().await.map_err(fail)?;
        let adapter = adapters.into_iter().next().ok_or_else(|| {
            Stop::new(
                "E_WIFI",
                "This computer has no Bluetooth adapter that can be used.",
            )
        })?;
        adapter
            .start_scan(ScanFilter {
                services: vec![service],
            })
            .await
            .map_err(fail)?;
        Ok::<_, Stop>(adapter)
    })?;
    let started = Instant::now();
    let found = improv::find_echo(limits.connect, &mut || {
        runtime.block_on(async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let mut devices = Vec::new();
            for peripheral in adapter.peripherals().await.map_err(fail)? {
                if let Ok(Some(properties)) = peripheral.properties().await {
                    devices.push(Nearby {
                        id: peripheral.id(),
                        offers_setup: properties.services.contains(&service),
                        name: properties.local_name,
                    });
                }
            }
            Ok((started.elapsed(), devices))
        })
    });
    let (peripheral, characteristics, name) = runtime.block_on(async {
        let _ = adapter.stop_scan().await;
        let (id, name) = found?;
        let peripheral = adapter.peripheral(&id).await.map_err(fail)?;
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
            match within(&self.runtime, left, stream.next()) {
                None => return Ok(None),
                Some(None) => {
                    return Err(Stop::new(
                        "E_WIFI",
                        "The Bluetooth connection to the Echo was lost.",
                    ));
                }
                Some(Some(value)) => {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wait_runs_on_a_thread_without_a_runtime() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let limit = Duration::from_millis(20);
        assert_eq!(within(&runtime, limit, async { 7 }), Some(7));
        assert_eq!(within(&runtime, limit, std::future::pending::<u8>()), None);
    }
}
