use meshtastic::protobufs::{FromRadio, PortNum, ToRadio, from_radio, mesh_packet, to_radio};
use prost::Message;
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    process::{Command, Stdio},
    time::Duration,
};

fn read_frame(s: &mut TcpStream) -> to_radio::PayloadVariant {
    let mut header = [0; 4];
    s.read_exact(&mut header).unwrap();
    assert_eq!(&header[..2], &[0x94, 0xc3]);
    let mut bytes = vec![0; u16::from_be_bytes([header[2], header[3]]) as usize];
    s.read_exact(&mut bytes).unwrap();
    ToRadio::decode(&bytes[..])
        .unwrap()
        .payload_variant
        .unwrap()
}

#[test]
fn radio_handshake_and_broadcast() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let ntfy = TcpListener::bind("127.0.0.1:0").unwrap();
    let topic = format!("http://{}/test", ntfy.local_addr().unwrap());
    let notification = std::thread::spawn(move || {
        let (mut client, _) = ntfy.accept().unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut request = Vec::new();
        let mut chunk = [0; 1024];
        while !request.ends_with(b"LABTEST") {
            let n = client.read(&mut chunk).unwrap();
            assert!(n > 0);
            request.extend(&chunk[..n]);
        }
        client
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
            .unwrap();
        let request = String::from_utf8(request).unwrap();
        assert!(request.starts_with("POST /test "));
        assert!(request.contains("Title: Required Weekly Test"));
    });
    let audio = Command::new("python3")
        .args([
            "-B",
            "-c",
            "from sim.player import fixture; import sys; sys.stdout.buffer.write(fixture())",
        ])
        .output()
        .unwrap();
    assert!(audio.status.success());
    let mut app = Command::new(env!("CARGO_BIN_EXE_Meshtastic-SAME-EAS-Alerter"))
        .args(["--host", &addr.to_string(), "-t", "4", "--hops", "2"])
        .args(["--ntfy", &topic])
        .env("no_proxy", "*")
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    app.stdin.take().unwrap().write_all(&audio.stdout).unwrap();
    listener.set_nonblocking(true).unwrap();
    let (mut socket, _) = loop {
        if let Ok(s) = listener.accept() {
            break s;
        }
        assert!(app.try_wait().unwrap().is_none(), "no connection");
        std::thread::sleep(Duration::from_millis(10));
    };
    socket.set_nonblocking(false).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let to_radio::PayloadVariant::WantConfigId(id) = read_frame(&mut socket) else {
        panic!()
    };
    let reply = FromRadio {
        payload_variant: Some(from_radio::PayloadVariant::ConfigCompleteId(id)),
        ..Default::default()
    }
    .encode_to_vec();
    socket.write_all(b"boot log\n\x94\xc3").unwrap();
    socket
        .write_all(&(reply.len() as u16).to_be_bytes())
        .unwrap();
    socket.write_all(&reply).unwrap();
    let to_radio::PayloadVariant::Packet(p) = read_frame(&mut socket) else {
        panic!()
    };
    assert_eq!((p.to, p.channel, p.hop_limit), (u32::MAX, 4, 2));
    let Some(mesh_packet::PayloadVariant::Decoded(d)) = p.payload_variant else {
        panic!()
    };
    assert_eq!(d.portnum, PortNum::TextMessageApp as i32);
    assert!(
        String::from_utf8(d.payload)
            .unwrap()
            .contains("Santa Clara")
    );
    assert!(app.wait().unwrap().success());
    notification.join().unwrap();
}

fn feedback(stream: &mut TcpStream, variant: from_radio::PayloadVariant) {
    let payload = FromRadio {
        payload_variant: Some(variant),
        ..Default::default()
    }
    .encode_to_vec();
    stream.write_all(&[0x94, 0xc3]).unwrap();
    stream
        .write_all(&(payload.len() as u16).to_be_bytes())
        .unwrap();
    stream.write_all(&payload).unwrap();
}
#[test]
fn tracks_queue_and_routing_ack() {
    use meshtastic::protobufs::{
        Data, MeshPacket, MyNodeInfo, QueueStatus, Routing, from_radio::PayloadVariant as In,
        routing,
    };
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let pcm = Command::new("python3")
        .args([
            "-B",
            "-c",
            "from sim.player import fixture;import sys;sys.stdout.buffer.write(fixture())",
        ])
        .output()
        .unwrap();
    let mut app = Command::new(env!("CARGO_BIN_EXE_Meshtastic-SAME-EAS-Alerter"))
        .args([
            "--meshtasticd",
            &server.local_addr().unwrap().to_string(),
            "--track-delivery",
            "-t",
            "2",
            "--defer-seconds",
            "1",
        ])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let (mut s, _) = server.accept().unwrap();
    s.set_read_timeout(Some(Duration::from_secs(6))).unwrap();
    let to_radio::PayloadVariant::WantConfigId(id) = read_frame(&mut s) else {
        panic!()
    };
    feedback(
        &mut s,
        In::MyInfo(MyNodeInfo {
            my_node_num: 42,
            ..Default::default()
        }),
    );
    feedback(
        &mut s,
        In::QueueStatus(QueueStatus {
            maxlen: 8,
            ..Default::default()
        }),
    );
    feedback(&mut s, In::ConfigCompleteId(id));
    app.stdin.as_mut().unwrap().write_all(&pcm.stdout).unwrap();
    let to_radio::PayloadVariant::Packet(p) = read_frame(&mut s) else {
        panic!()
    };
    assert_ne!(p.id, 0);
    assert!(p.want_ack);
    feedback(
        &mut s,
        In::QueueStatus(QueueStatus {
            maxlen: 8,
            free: 4,
            mesh_packet_id: p.id,
            res: 0,
        }),
    );
    feedback(
        &mut s,
        In::Packet(MeshPacket {
            to: 42,
            from: 42,
            payload_variant: Some(mesh_packet::PayloadVariant::Decoded(Data {
                portnum: PortNum::RoutingApp as i32,
                request_id: p.id,
                payload: Routing {
                    variant: Some(routing::Variant::ErrorReason(0)),
                }
                .encode_to_vec(),
                ..Default::default()
            })),
            ..Default::default()
        }),
    );
    let result = app.wait_with_output().unwrap();
    let log = String::from_utf8(result.stderr).unwrap();
    for entry in [
        "mesh_busy deferred",
        "status=written",
        "status=radio_queued",
        "status=acknowledged",
    ] {
        assert!(log.contains(entry), "{log}");
    }
    assert!(!log.contains("status=unconfirmed"));
    assert!(result.status.success());
}
