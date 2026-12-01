//! Synchronous TCP client for the OpenRGB SDK server (`std::net::TcpStream`).

use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

use super::protocol::{
    HEADER_LEN, MAX_PAYLOAD_SIZE, PACKET_ID_DEVICE_LIST_UPDATED,
    PACKET_ID_PROFILEMANAGER_GET_PROFILE_LIST, PACKET_ID_PROFILEMANAGER_LOAD_PROFILE,
    PACKET_ID_REQUEST_CONTROLLER_COUNT, PACKET_ID_REQUEST_CONTROLLER_DATA,
    PACKET_ID_REQUEST_PROTOCOL_VERSION, PACKET_ID_RGBCONTROLLER_SETCUSTOMMODE,
    PACKET_ID_RGBCONTROLLER_UPDATELEDS, PACKET_ID_SET_CLIENT_NAME, PacketHeader,
    decode_controller_data, decode_header, decode_profile_list, decode_u32, encode_c_string,
    encode_packet, encode_u32, encode_update_leds,
};
use super::{CLIENT_NAME, Controller, MAX_PROTOCOL_VERSION, OpenRgbError, Rgb};

/// Maximum consecutive unsolicited server notifications skipped while awaiting a response.
const MAX_SKIPPED_NOTIFICATIONS: usize = 16;

/// Connected OpenRGB SDK TCP client.
#[derive(Debug)]
pub struct Client {
    stream: TcpStream,
    protocol_version: u32,
}

impl Client {
    /// Connect to an OpenRGB SDK server, negotiate protocol version (capped at 4),
    /// and register the client name `"Switchboard"`.
    ///
    /// A refused or timed-out TCP connection returns [`OpenRgbError::NotRunning`].
    pub fn connect(host: &str, port: u16, timeout: Duration) -> Result<Self, OpenRgbError> {
        let stream = connect_tcp(host, port, timeout)?;
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;
        let _ = stream.set_nodelay(true);

        let mut client = Self {
            stream,
            protocol_version: 0,
        };

        let server_version = client.negotiate_protocol_version()?;
        let negotiated = MAX_PROTOCOL_VERSION.min(server_version);
        if negotiated == 0 {
            return Err(OpenRgbError::UnsupportedProtocolVersion(0));
        }
        client.protocol_version = negotiated;

        let name_payload = encode_c_string(CLIENT_NAME)?;
        client.send_packet(0, PACKET_ID_SET_CLIENT_NAME, &name_payload)?;

        Ok(client)
    }

    /// Negotiated OpenRGB SDK protocol version (`1..=4`).
    pub const fn protocol_version(&self) -> u32 {
        self.protocol_version
    }

    /// Query the number of controllers currently registered on the server.
    pub fn controller_count(&mut self) -> Result<u32, OpenRgbError> {
        self.send_packet(0, PACKET_ID_REQUEST_CONTROLLER_COUNT, &[])?;
        let (_, payload) = self.read_response(PACKET_ID_REQUEST_CONTROLLER_COUNT)?;
        decode_u32(&payload)
    }

    /// Fetch and decode the state of controller `index`.
    pub fn controller(&mut self, index: u32) -> Result<Controller, OpenRgbError> {
        let req = encode_u32(self.protocol_version);
        self.send_packet(index, PACKET_ID_REQUEST_CONTROLLER_DATA, &req)?;
        let (_, payload) = self.read_response(PACKET_ID_REQUEST_CONTROLLER_DATA)?;
        decode_controller_data(index, self.protocol_version, &payload)
    }

    /// Fetch every controller currently registered on the server.
    pub fn controllers(&mut self) -> Result<Vec<Controller>, OpenRgbError> {
        let count = self.controller_count()?;
        let mut out = Vec::with_capacity(count as usize);
        for index in 0..count {
            out.push(self.controller(index)?);
        }
        Ok(out)
    }

    /// Switch controller `index` to custom mode and apply per-LED `colors`.
    ///
    /// Validates that `colors.len()` matches the controller's LED count before sending
    /// `RGBCONTROLLER_SETCUSTOMMODE` or `RGBCONTROLLER_UPDATELEDS`.
    pub fn set_controller_colors(
        &mut self,
        index: u32,
        colors: &[Rgb],
    ) -> Result<(), OpenRgbError> {
        let ctrl = self.controller(index)?;
        if colors.len() != ctrl.leds.len() {
            return Err(OpenRgbError::ColorCountMismatch {
                expected: ctrl.leds.len(),
                actual: colors.len(),
            });
        }

        let payload = encode_update_leds(colors)?;
        self.send_packet(index, PACKET_ID_RGBCONTROLLER_SETCUSTOMMODE, &[])?;
        self.send_packet(index, PACKET_ID_RGBCONTROLLER_UPDATELEDS, &payload)?;
        Ok(())
    }

    /// Request the list of saved profile names from the server (protocol v2+).
    pub fn profile_list(&mut self) -> Result<Vec<String>, OpenRgbError> {
        self.require_version(2, "profile list")?;
        self.send_packet(0, PACKET_ID_PROFILEMANAGER_GET_PROFILE_LIST, &[])?;
        let (_, payload) = self.read_response(PACKET_ID_PROFILEMANAGER_GET_PROFILE_LIST)?;
        decode_profile_list(&payload)
    }

    /// Ask the server to load a saved profile by name (protocol v2+).
    pub fn load_profile(&mut self, name: &str) -> Result<(), OpenRgbError> {
        self.require_version(2, "load profile")?;
        if name.is_empty() {
            return Err(OpenRgbError::InvalidInput(
                "profile name must not be empty".to_owned(),
            ));
        }
        let payload = encode_c_string(name)?;
        self.send_packet(0, PACKET_ID_PROFILEMANAGER_LOAD_PROFILE, &payload)?;
        Ok(())
    }

    fn require_version(&self, required: u32, feature: &'static str) -> Result<(), OpenRgbError> {
        if self.protocol_version < required {
            return Err(OpenRgbError::UnsupportedOperation {
                feature,
                required,
                negotiated: self.protocol_version,
            });
        }
        Ok(())
    }

    fn negotiate_protocol_version(&mut self) -> Result<u32, OpenRgbError> {
        let req = encode_u32(MAX_PROTOCOL_VERSION);
        self.send_packet(0, PACKET_ID_REQUEST_PROTOCOL_VERSION, &req)?;
        match self.read_response(PACKET_ID_REQUEST_PROTOCOL_VERSION) {
            Ok((_, payload)) => decode_u32(&payload),
            Err(OpenRgbError::Io(err))
                if matches!(err.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) =>
            {
                // Protocol v0 servers do not respond to REQUEST_PROTOCOL_VERSION.
                Err(OpenRgbError::UnsupportedProtocolVersion(0))
            }
            Err(err) => Err(err),
        }
    }

    fn send_packet(
        &mut self,
        device_id: u32,
        packet_id: u32,
        payload: &[u8],
    ) -> Result<(), OpenRgbError> {
        let frame = encode_packet(device_id, packet_id, payload)?;
        self.stream.write_all(&frame)?;
        self.stream.flush()?;
        Ok(())
    }

    fn read_response(
        &mut self,
        expected_packet_id: u32,
    ) -> Result<(PacketHeader, Vec<u8>), OpenRgbError> {
        for _ in 0..=MAX_SKIPPED_NOTIFICATIONS {
            let mut header_buf = [0u8; HEADER_LEN];
            self.stream.read_exact(&mut header_buf)?;
            let header = decode_header(&header_buf)?;
            if header.payload_size > MAX_PAYLOAD_SIZE {
                return Err(OpenRgbError::Protocol(format!(
                    "packet payload size {} exceeds limit {MAX_PAYLOAD_SIZE}",
                    header.payload_size
                )));
            }
            let mut payload = vec![0u8; header.payload_size as usize];
            if !payload.is_empty() {
                self.stream.read_exact(&mut payload)?;
            }

            if header.packet_id == PACKET_ID_DEVICE_LIST_UPDATED
                && expected_packet_id != PACKET_ID_DEVICE_LIST_UPDATED
            {
                continue;
            }
            if header.packet_id != expected_packet_id {
                return Err(OpenRgbError::Protocol(format!(
                    "unexpected packet id {}: expected {expected_packet_id}",
                    header.packet_id
                )));
            }
            return Ok((header, payload));
        }

        Err(OpenRgbError::Protocol(format!(
            "exceeded {MAX_SKIPPED_NOTIFICATIONS} skipped notifications waiting for packet id {expected_packet_id}"
        )))
    }
}

fn connect_tcp(host: &str, port: u16, timeout: Duration) -> Result<TcpStream, OpenRgbError> {
    let addrs: Vec<SocketAddr> = (host, port)
        .to_socket_addrs()
        .map_err(|err| classify_connect_error(host, port, err))?
        .collect();
    if addrs.is_empty() {
        return Err(OpenRgbError::InvalidInput(format!(
            "host '{host}' did not resolve to any socket address"
        )));
    }

    let mut last_err: Option<std::io::Error> = None;
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, timeout) {
            Ok(stream) => return Ok(stream),
            Err(err) => last_err = Some(err),
        }
    }

    let err = last_err.unwrap_or_else(|| {
        std::io::Error::new(ErrorKind::ConnectionRefused, "connection attempt failed")
    });
    Err(classify_connect_error(host, port, err))
}

fn classify_connect_error(host: &str, port: u16, err: std::io::Error) -> OpenRgbError {
    if matches!(
        err.kind(),
        ErrorKind::ConnectionRefused
            | ErrorKind::TimedOut
            | ErrorKind::WouldBlock
            | ErrorKind::AddrNotAvailable
    ) {
        OpenRgbError::NotRunning {
            host: host.to_owned(),
            port,
            source: err,
        }
    } else {
        OpenRgbError::Io(err)
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::thread;

    use super::*;
    use crate::openrgb::DeviceType;

    fn push_len_str(buf: &mut Vec<u8>, text: &str) {
        let bytes = text.as_bytes();
        let len = u16::try_from(bytes.len() + 1).unwrap();
        buf.extend_from_slice(&len.to_le_bytes());
        buf.extend_from_slice(bytes);
        buf.push(0);
    }

    fn build_two_led_controller_v4(serial: &str) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&6i32.to_le_bytes()); // Mouse
        push_len_str(&mut body, "Test Mouse");
        push_len_str(&mut body, "Acme");
        push_len_str(&mut body, "Wireless Mouse");
        push_len_str(&mut body, "2.0");
        push_len_str(&mut body, serial);
        push_len_str(&mut body, "HID: mouse0");

        body.extend_from_slice(&1u16.to_le_bytes()); // num_modes
        body.extend_from_slice(&0i32.to_le_bytes()); // active_mode
        push_len_str(&mut body, "Direct");
        body.extend_from_slice(&0i32.to_le_bytes()); // mode_value
        body.extend_from_slice(&0x10u32.to_le_bytes()); // flags
        body.extend_from_slice(&0u32.to_le_bytes()); // speed_min
        body.extend_from_slice(&0u32.to_le_bytes()); // speed_max
        body.extend_from_slice(&0u32.to_le_bytes()); // brightness_min (v3)
        body.extend_from_slice(&100u32.to_le_bytes()); // brightness_max (v3)
        body.extend_from_slice(&0u32.to_le_bytes()); // colors_min
        body.extend_from_slice(&0u32.to_le_bytes()); // colors_max
        body.extend_from_slice(&0u32.to_le_bytes()); // speed
        body.extend_from_slice(&100u32.to_le_bytes()); // brightness (v3)
        body.extend_from_slice(&0u32.to_le_bytes()); // direction
        body.extend_from_slice(&1u32.to_le_bytes()); // PerLed
        body.extend_from_slice(&0u16.to_le_bytes()); // mode_num_colors

        body.extend_from_slice(&1u16.to_le_bytes()); // num_zones
        push_len_str(&mut body, "Body");
        body.extend_from_slice(&1i32.to_le_bytes()); // Linear
        body.extend_from_slice(&2u32.to_le_bytes()); // leds_min
        body.extend_from_slice(&2u32.to_le_bytes()); // leds_max
        body.extend_from_slice(&2u32.to_le_bytes()); // leds_count
        body.extend_from_slice(&0u16.to_le_bytes()); // matrix_len = 0
        body.extend_from_slice(&0u16.to_le_bytes()); // num_segments = 0 (v4)

        body.extend_from_slice(&2u16.to_le_bytes()); // num_leds
        push_len_str(&mut body, "Logo");
        body.extend_from_slice(&0u32.to_le_bytes());
        push_len_str(&mut body, "Wheel");
        body.extend_from_slice(&1u32.to_le_bytes());

        body.extend_from_slice(&2u16.to_le_bytes()); // num_colors
        body.extend_from_slice(&[0x10, 0x20, 0x30, 0x00]);
        body.extend_from_slice(&[0x10, 0x20, 0x30, 0x00]);

        let data_size = u32::try_from(body.len() + 4).unwrap();
        let mut payload = Vec::with_capacity(body.len() + 4);
        payload.extend_from_slice(&data_size.to_le_bytes());
        payload.extend_from_slice(&body);
        payload
    }

    fn build_profile_list_payload(names: &[&str]) -> Vec<u8> {
        let mut body = Vec::new();
        let count = u16::try_from(names.len()).unwrap();
        body.extend_from_slice(&count.to_le_bytes());
        for name in names {
            push_len_str(&mut body, name);
        }
        let data_size = u32::try_from(body.len() + 4).unwrap();
        let mut payload = Vec::with_capacity(body.len() + 4);
        payload.extend_from_slice(&data_size.to_le_bytes());
        payload.extend_from_slice(&body);
        payload
    }

    fn spawn_fake_server(
        server_version: u32,
        controller_payload: Vec<u8>,
        profiles_payload: Vec<u8>,
    ) -> (u16, thread::JoinHandle<Vec<Vec<u8>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback test listener");
        let port = listener.local_addr().unwrap().port();

        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept client");
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut received = Vec::new();

            loop {
                let mut hdr_buf = [0u8; HEADER_LEN];
                match stream.read_exact(&mut hdr_buf) {
                    Ok(()) => {}
                    Err(err) if err.kind() == ErrorKind::UnexpectedEof => break,
                    Err(err) => panic!("fake server header read failed: {err}"),
                }
                let header = decode_header(&hdr_buf).expect("valid client header");
                let mut payload = vec![0u8; header.payload_size as usize];
                if !payload.is_empty() {
                    stream
                        .read_exact(&mut payload)
                        .expect("read full client payload");
                }

                let mut raw = Vec::with_capacity(HEADER_LEN + payload.len());
                raw.extend_from_slice(&hdr_buf);
                raw.extend_from_slice(&payload);
                received.push(raw);

                match header.packet_id {
                    PACKET_ID_REQUEST_PROTOCOL_VERSION => {
                        let resp = encode_packet(
                            0,
                            PACKET_ID_REQUEST_PROTOCOL_VERSION,
                            &encode_u32(server_version),
                        )
                        .unwrap();
                        stream.write_all(&resp).unwrap();
                    }
                    PACKET_ID_REQUEST_CONTROLLER_COUNT => {
                        let resp = encode_packet(
                            0,
                            PACKET_ID_REQUEST_CONTROLLER_COUNT,
                            &encode_u32(1),
                        )
                        .unwrap();
                        stream.write_all(&resp).unwrap();
                    }
                    PACKET_ID_REQUEST_CONTROLLER_DATA => {
                        let resp = encode_packet(
                            header.device_id,
                            PACKET_ID_REQUEST_CONTROLLER_DATA,
                            &controller_payload,
                        )
                        .unwrap();
                        stream.write_all(&resp).unwrap();
                    }
                    PACKET_ID_PROFILEMANAGER_GET_PROFILE_LIST => {
                        let resp = encode_packet(
                            0,
                            PACKET_ID_PROFILEMANAGER_GET_PROFILE_LIST,
                            &profiles_payload,
                        )
                        .unwrap();
                        stream.write_all(&resp).unwrap();
                    }
                    PACKET_ID_SET_CLIENT_NAME
                    | PACKET_ID_RGBCONTROLLER_SETCUSTOMMODE
                    | PACKET_ID_RGBCONTROLLER_UPDATELEDS
                    | PACKET_ID_PROFILEMANAGER_LOAD_PROFILE => {}
                    other => panic!("unexpected packet id received by fake server: {other}"),
                }
            }

            received
        });

        (port, handle)
    }

    #[test]
    fn client_round_trips_against_in_process_fake_server_with_exact_wire_bytes() {
        let controller_payload = build_two_led_controller_v4("SECRET-MOUSE-SERIAL");
        let profiles_payload = build_profile_list_payload(&["Default", "Night"]);
        // Server advertises v5; client must negotiate down to MAX_PROTOCOL_VERSION (4).
        let (port, handle) = spawn_fake_server(5, controller_payload, profiles_payload);

        let mut client =
            Client::connect("127.0.0.1", port, Duration::from_secs(2)).expect("connect");
        assert_eq!(client.protocol_version(), 4);

        assert_eq!(client.controller_count().unwrap(), 1);
        let ctrl = client.controller(0).unwrap();
        assert_eq!(ctrl.name, "Test Mouse");
        assert_eq!(ctrl.vendor, "Acme");
        assert_eq!(ctrl.device_type, DeviceType::Mouse);
        assert_eq!(ctrl.leds.len(), 2);
        assert_eq!(
            ctrl.colors,
            vec![Rgb::new(0x10, 0x20, 0x30), Rgb::new(0x10, 0x20, 0x30)]
        );
        assert!(!format!("{ctrl:?}").contains("SECRET-MOUSE-SERIAL"));

        // Mismatched LED color count fails before sending SETCUSTOMMODE / UPDATELEDS.
        let mismatch = client.set_controller_colors(0, &[Rgb::new(0xFF, 0x00, 0x00)]);
        assert!(matches!(
            mismatch,
            Err(OpenRgbError::ColorCountMismatch {
                expected: 2,
                actual: 1
            })
        ));

        let new_colors = [Rgb::new(0xAA, 0xBB, 0xCC), Rgb::new(0x11, 0x22, 0x33)];
        client.set_controller_colors(0, &new_colors).unwrap();

        let profiles = client.profile_list().unwrap();
        assert_eq!(profiles, vec!["Default".to_owned(), "Night".to_owned()]);
        client.load_profile("Night").unwrap();

        drop(client);
        let sent = handle.join().expect("fake server exited cleanly");

        let expected = vec![
            // 1. Negotiate protocol version (client max = 4)
            encode_packet(0, PACKET_ID_REQUEST_PROTOCOL_VERSION, &4u32.to_le_bytes()).unwrap(),
            // 2. Register client name "Switchboard\0"
            encode_packet(0, PACKET_ID_SET_CLIENT_NAME, b"Switchboard\0").unwrap(),
            // 3. Request controller count
            encode_packet(0, PACKET_ID_REQUEST_CONTROLLER_COUNT, &[]).unwrap(),
            // 4. Request controller 0 data at negotiated version 4
            encode_packet(0, PACKET_ID_REQUEST_CONTROLLER_DATA, &4u32.to_le_bytes()).unwrap(),
            // 5. Validation fetch for failed set_controller_colors (no write packets follow)
            encode_packet(0, PACKET_ID_REQUEST_CONTROLLER_DATA, &4u32.to_le_bytes()).unwrap(),
            // 6. Validation fetch for valid set_controller_colors
            encode_packet(0, PACKET_ID_REQUEST_CONTROLLER_DATA, &4u32.to_le_bytes()).unwrap(),
            // 7. Set custom mode before updating LEDs
            encode_packet(0, PACKET_ID_RGBCONTROLLER_SETCUSTOMMODE, &[]).unwrap(),
            // 8. Update LEDs with exact RGB0 wire layout
            encode_packet(
                0,
                PACKET_ID_RGBCONTROLLER_UPDATELEDS,
                &[
                    14, 0, 0, 0, // data_size
                    2, 0, // num_colors
                    0xAA, 0xBB, 0xCC, 0x00, // LED 0
                    0x11, 0x22, 0x33, 0x00, // LED 1
                ],
            )
            .unwrap(),
            // 9. Request profile list
            encode_packet(0, PACKET_ID_PROFILEMANAGER_GET_PROFILE_LIST, &[]).unwrap(),
            // 10. Load profile "Night\0"
            encode_packet(0, PACKET_ID_PROFILEMANAGER_LOAD_PROFILE, b"Night\0").unwrap(),
        ];

        assert_eq!(sent, expected);
    }

    #[test]
    fn refused_connection_returns_not_running_variant() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);

        let err = Client::connect("127.0.0.1", port, Duration::from_millis(500)).unwrap_err();
        assert!(matches!(err, OpenRgbError::NotRunning { port: p, .. } if p == port));
    }

    #[test]
    fn protocol_v1_rejects_profile_operations() {
        let (port, handle) = spawn_fake_server(1, Vec::new(), Vec::new());

        let mut client =
            Client::connect("127.0.0.1", port, Duration::from_secs(2)).expect("connect");
        assert_eq!(client.protocol_version(), 1);

        assert!(matches!(
            client.profile_list(),
            Err(OpenRgbError::UnsupportedOperation {
                required: 2,
                negotiated: 1,
                ..
            })
        ));
        assert!(matches!(
            client.load_profile("Night"),
            Err(OpenRgbError::UnsupportedOperation {
                required: 2,
                negotiated: 1,
                ..
            })
        ));

        drop(client);
        let _ = handle.join().unwrap();
    }
}
