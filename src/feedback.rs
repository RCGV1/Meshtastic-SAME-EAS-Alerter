//! Feedback is advisory. A broadcast acknowledgment cannot prove delivery to a phone.
use meshtastic::protobufs::{
    FromRadio, PortNum, Routing, Telemetry, from_radio::PayloadVariant as In, mesh_packet, routing,
    telemetry,
};
use prost::Message;
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

#[derive(Default)]
pub struct Feedback {
    buffer: Vec<u8>,
    local: Option<u32>,
    pending: HashMap<u32, (Instant, Option<String>)>,
    pub rejected: Vec<String>,
    full: Option<Instant>,
    usage: Option<(Instant, f32)>,
}
impl Feedback {
    pub fn reset(&mut self) {
        self.buffer.clear();
        self.local = None;
        self.full = None;
        self.usage = None;
    }
    pub fn waiting(&self) -> bool {
        !self.pending.is_empty()
    }
    pub fn busy(&self, limit: u8) -> bool {
        self.full
            .is_some_and(|t| t.elapsed() < Duration::from_secs(5))
            || self
                .usage
                .is_some_and(|(t, u)| t.elapsed() < Duration::from_secs(90) && u >= limit as f32)
    }
    pub fn sent(&mut self, id: u32, key: Option<String>) {
        if id != 0 {
            self.pending.insert(id, (Instant::now(), key));
            eprintln!("mesh_id={id} status=written");
        }
    }
    pub fn expire(&mut self, closing: bool) {
        self.pending.retain(|id, (t, _)| {
            let keep = !closing && t.elapsed() < Duration::from_secs(90);
            if !keep {
                crate::dashboard::event(
                    "feedback",
                    || serde_json::json!({"id":id,"status":"unconfirmed"}),
                );
                eprintln!("mesh_id={id} status=unconfirmed");
            }
            keep
        });
    }
    pub fn feed(&mut self, data: &[u8]) {
        self.buffer.extend_from_slice(data);
        let mut offset = 0;
        while offset + 4 <= self.buffer.len() {
            let b = &self.buffer[offset..];
            let len = u16::from_be_bytes([b[2], b[3]]) as usize;
            if b[..2] != [0x94, 0xc3] || len > 512 {
                offset += 1;
                continue;
            }
            if b.len() < len + 4 {
                break;
            }
            if let Ok(msg) = FromRadio::decode(&b[4..4 + len]) {
                self.handle(msg);
            }
            offset += 4 + len;
        }
        self.buffer.drain(..offset);
    }
    pub fn handle(&mut self, msg: FromRadio) {
        match msg.payload_variant {
            Some(In::MyInfo(m)) => self.local = Some(m.my_node_num),
            Some(In::QueueStatus(q)) => {
                if q.maxlen > 0 {
                    self.full = (q.free == 0).then(Instant::now);
                }
                let id = q.mesh_packet_id;
                if self.pending.contains_key(&id) {
                    if q.res == 0 {
                        crate::dashboard::event(
                            "feedback",
                            || serde_json::json!({"id":id,"status":"radio_queued"}),
                        );
                        eprintln!("mesh_id={id} status=radio_queued free={}", q.free);
                    } else {
                        if let Some((_, Some(key))) = self.pending.remove(&id) {
                            self.rejected.push(key);
                        }
                        crate::dashboard::event(
                            "feedback",
                            || serde_json::json!({"id":id,"status":"rejected"}),
                        );
                        eprintln!("mesh_id={id} status=rejected code={}", q.res);
                    }
                }
            }
            Some(In::Packet(p)) => {
                let Some(mesh_packet::PayloadVariant::Decoded(d)) = p.payload_variant else {
                    return;
                };
                if d.portnum == PortNum::TelemetryApp as i32
                    && self.local == Some(p.from)
                    && let Ok(t) = Telemetry::decode(d.payload.as_slice())
                    && let Some(telemetry::Variant::DeviceMetrics(m)) = t.variant
                    && let Some(u) = m.channel_utilization.filter(|u| (0.0..=100.0).contains(u))
                {
                    self.usage = Some((Instant::now(), u));
                }
                let id = d.request_id;
                if d.portnum == PortNum::RoutingApp as i32
                    && self.pending.contains_key(&id)
                    && self.local.is_some_and(|n| n == p.to)
                    && let Ok(r) = Routing::decode(d.payload.as_slice())
                    && let Some(routing::Variant::ErrorReason(code)) = r.variant
                {
                    self.pending.remove(&id);
                    if code == 0 {
                        crate::dashboard::event(
                            "feedback",
                            || serde_json::json!({"id":id,"status":"acknowledged"}),
                        );
                        eprintln!("mesh_id={id} status=acknowledged");
                    } else {
                        crate::dashboard::event(
                            "feedback",
                            || serde_json::json!({"id":id,"status":"nack"}),
                        );
                        eprintln!("mesh_id={id} status=nack code={code}");
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use meshtastic::protobufs::{Data, DeviceMetrics, MeshPacket, QueueStatus};
    #[test]
    fn split_frames_and_explicit_rejection() {
        let mut f = Feedback::default();
        f.sent(123, Some("header".into()));
        let q = FromRadio {
            payload_variant: Some(In::QueueStatus(QueueStatus {
                mesh_packet_id: 123,
                maxlen: 8,
                free: 0,
                res: 1,
            })),
            ..Default::default()
        }
        .encode_to_vec();
        f.feed(&[0, 1, 0x94]);
        f.feed(&[0xc3, 0, q.len() as u8]);
        f.feed(&q[..1]);
        assert!(!f.busy(50));
        f.feed(&q[1..]);
        assert!(f.busy(50));
        assert_eq!(f.rejected, ["header"]);
        assert!(!f.waiting());
        f.reset();
        assert!(!f.busy(50));
    }
    #[test]
    fn only_fresh_local_utilization_matters() {
        let mut f = Feedback {
            local: Some(42),
            ..Default::default()
        };
        let report = |from| FromRadio {
            payload_variant: Some(In::Packet(MeshPacket {
                from,
                payload_variant: Some(mesh_packet::PayloadVariant::Decoded(Data {
                    portnum: PortNum::TelemetryApp as i32,
                    payload: Telemetry {
                        variant: Some(telemetry::Variant::DeviceMetrics(DeviceMetrics {
                            channel_utilization: Some(65.),
                            ..Default::default()
                        })),
                        ..Default::default()
                    }
                    .encode_to_vec(),
                    ..Default::default()
                })),
                ..Default::default()
            })),
            ..Default::default()
        };
        f.handle(report(99));
        assert!(!f.busy(40));
        f.handle(report(42));
        assert!(f.busy(40));
        assert!(!f.busy(80));
        f.usage.as_mut().unwrap().0 -= Duration::from_secs(91);
        assert!(!f.busy(40));
    }
}
