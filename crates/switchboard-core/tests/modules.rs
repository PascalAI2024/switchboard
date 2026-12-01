//! Integration tests for device module schema validation, fixture rendering,
//! hand-written HID++ trace compatibility, and capture replay.

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

use switchboard_core::hid::HidDeviceInfo;
use switchboard_core::hidpp::{
    self, Client, FEATURE_ADJUSTABLE_DPI, FEATURE_REPORT_RATE, HidppError, RecordingTransport,
    SW_ID, Transport, encode_long,
};
use switchboard_core::module::{self, Capture, Registry, render, render_with_wire, replay};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("switchboard-core lives under crates/")
        .parent()
        .expect("crates/ lives under workspace root")
        .to_path_buf()
}

fn collect_json_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = fs::read_dir(dir)
        .unwrap_or_else(|err| panic!("failed to read directory '{}': {err}", dir.display()));
    for entry in entries {
        let entry = entry.expect("directory entry should be readable");
        let path = entry.path();
        if path.is_dir() {
            collect_json_files(&path, out);
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("json") {
            out.push(path);
        }
    }
}

#[test]
fn all_modules_validate_against_schema_and_load() {
    let root = workspace_root();
    let schema_path = root.join("schema").join("module.v0.json");
    let schema_raw = fs::read_to_string(&schema_path)
        .unwrap_or_else(|err| panic!("failed to read '{}': {err}", schema_path.display()));
    let schema_json: serde_json::Value =
        serde_json::from_str(&schema_raw).expect("schema/module.v0.json must be valid JSON");

    let validator = jsonschema::draft202012::new(&schema_json)
        .expect("schema/module.v0.json must be a valid JSON Schema Draft 2020-12 document");

    let modules_dir = root.join("modules");
    let mut module_files = Vec::new();
    collect_json_files(&modules_dir, &mut module_files);
    module_files.sort();
    assert!(
        !module_files.is_empty(),
        "expected at least one module under '{}'",
        modules_dir.display()
    );

    for path in &module_files {
        let raw = fs::read_to_string(path)
            .unwrap_or_else(|err| panic!("failed to read '{}': {err}", path.display()));
        let doc: serde_json::Value = serde_json::from_str(&raw)
            .unwrap_or_else(|err| panic!("invalid JSON in '{}': {err}", path.display()));

        let errors: Vec<String> = validator
            .iter_errors(&doc)
            .map(|err| err.to_string())
            .collect();
        assert!(
            errors.is_empty(),
            "module '{}' failed schema validation:\n{}",
            path.display(),
            errors.join("\n")
        );

        module::load(&raw)
            .unwrap_or_else(|err| panic!("module::load failed for '{}': {err}", path.display()));
    }

    let registry = Registry::load_dir(&modules_dir).expect("Registry::load_dir should succeed");
    assert_eq!(registry.entries().len(), module_files.len());
}

#[test]
fn logitech_send_templates_render_byte_exact() {
    let path = workspace_root()
        .join("modules")
        .join("logitech")
        .join("lightspeed-hidpp-mouse.json");
    let m = module::load_file(&path).expect("Logitech module should load");
    let len = m.transport.report_length;
    assert_eq!(len, hidpp::LONG_LEN);

    let mut vars: BTreeMap<String, i64> = m.constants.clone();
    assert_eq!(vars.get("device_index"), Some(&1));

    // Session step 0: IRoot::getFeature(0x2201 AdjustableDPI)
    let dpi_feat_req = render(
        &m.session[0].send,
        &vars,
        len,
        m.session[0].checksum.as_ref(),
    )
    .expect("dpi_feature session template should render");
    let expected_dpi_feat = encode_long(1, 0x00, 0, SW_ID, &[0x22, 0x01, 0x00])
        .unwrap()
        .to_vec();
    assert_eq!(dpi_feat_req, expected_dpi_feat);

    // Session step 1: IRoot::getFeature(0x8060 ReportRate)
    let rate_feat_req = render(
        &m.session[1].send,
        &vars,
        len,
        m.session[1].checksum.as_ref(),
    )
    .expect("rate_feature session template should render");
    let expected_rate_feat = encode_long(1, 0x00, 0, SW_ID, &[0x80, 0x60, 0x00])
        .unwrap()
        .to_vec();
    assert_eq!(rate_feat_req, expected_rate_feat);

    // Simulate captured feature indices from session replies.
    vars.insert("dpi_feature".to_owned(), 0x07);
    vars.insert("rate_feature".to_owned(), 0x0B);

    // DPI read (sensor 0)
    let dpi_cap = &m.capabilities["dpi"];
    let dpi_read_op = dpi_cap.read_op().expect("dpi must have read op");
    let dpi_read_bytes = render(&dpi_read_op.send, &vars, len, dpi_read_op.checksum.as_ref())
        .expect("dpi read template should render");
    let expected_dpi_read = encode_long(1, 0x07, 2, SW_ID, &[0x00]).unwrap().to_vec();
    assert_eq!(dpi_read_bytes, expected_dpi_read);

    // DPI write (800, 1600, 25600)
    let dpi_write_op = dpi_cap.write_op().expect("dpi must have write op");
    for dpi in [100u16, 800, 1600, 25600] {
        let mut wvars = vars.clone();
        wvars.insert("value".to_owned(), i64::from(dpi));
        let rendered = render_with_wire(
            &dpi_write_op.send,
            &wvars,
            Some(i64::from(dpi)),
            len,
            dpi_write_op.checksum.as_ref(),
        )
        .expect("dpi write template should render");
        let [hi, lo] = dpi.to_be_bytes();
        let expected = encode_long(1, 0x07, 3, SW_ID, &[0x00, hi, lo])
            .unwrap()
            .to_vec();
        assert_eq!(rendered, expected, "DPI {dpi} rendered bytes mismatch");
    }

    // Polling rate read
    let rate_cap = &m.capabilities["polling_rate"];
    let rate_read_op = rate_cap.read_op().expect("polling_rate must have read op");
    let rate_read_bytes = render(
        &rate_read_op.send,
        &vars,
        len,
        rate_read_op.checksum.as_ref(),
    )
    .expect("polling_rate read template should render");
    let expected_rate_read = encode_long(1, 0x0B, 1, SW_ID, &[]).unwrap().to_vec();
    assert_eq!(rate_read_bytes, expected_rate_read);

    // Polling rate writes (1000Hz -> 1ms, 500Hz -> 2ms, 250Hz -> 4ms, 125Hz -> 8ms)
    let rate_write_op = rate_cap
        .write_op()
        .expect("polling_rate must have write op");
    for (hz, expected_ms) in [(1000i64, 1u8), (500, 2), (250, 4), (125, 8)] {
        let wire = rate_cap
            .logical_to_wire("polling_rate", hz)
            .expect("valid polling rate");
        assert_eq!(wire, i64::from(expected_ms));

        let mut wvars = vars.clone();
        wvars.insert("value".to_owned(), hz);
        let rendered = render_with_wire(
            &rate_write_op.send,
            &wvars,
            Some(wire),
            len,
            rate_write_op.checksum.as_ref(),
        )
        .expect("polling_rate write template should render");
        let expected = encode_long(1, 0x0B, 2, SW_ID, &[expected_ms])
            .unwrap()
            .to_vec();
        assert_eq!(
            rendered, expected,
            "polling_rate {hz}Hz rendered bytes mismatch"
        );
    }
}

struct MockHidppTransport {
    replies: RefCell<VecDeque<Vec<u8>>>,
}

impl MockHidppTransport {
    fn new(replies: Vec<Vec<u8>>) -> Self {
        Self {
            replies: RefCell::new(replies.into()),
        }
    }
}

impl Transport for MockHidppTransport {
    fn write(&self, _data: &[u8]) -> Result<(), HidppError> {
        Ok(())
    }

    fn read_timeout(&self, buf: &mut [u8], _ms: i32) -> Result<usize, HidppError> {
        match self.replies.borrow_mut().pop_front() {
            Some(pkt) => {
                let len = pkt.len().min(buf.len());
                buf[..len].copy_from_slice(&pkt[..len]);
                Ok(len)
            }
            None => Ok(0),
        }
    }
}

#[test]
fn hidpp_client_trace_replays_against_logitech_module() {
    let path = workspace_root()
        .join("modules")
        .join("logitech")
        .join("lightspeed-hidpp-mouse.json");
    let m = module::load_file(&path).expect("Logitech module should load");

    let replies = vec![
        // session: get_feature(0x2201) -> 0x07, get_feature(0x8060) -> 0x0B
        encode_long(1, 0, 0, SW_ID, &[0x07, 0x00, 0x02])
            .unwrap()
            .to_vec(),
        encode_long(1, 0, 0, SW_ID, &[0x0B, 0x00, 0x01])
            .unwrap()
            .to_vec(),
        // probe: get_dpi_list
        encode_long(
            1,
            0x07,
            1,
            SW_ID,
            &[0x00, 0x00, 0x64, 0xE0, 0x32, 0x64, 0x00, 0x00, 0x00],
        )
        .unwrap()
        .to_vec(),
        // read dpi -> 800
        encode_long(1, 0x07, 2, SW_ID, &[0x00, 0x03, 0x20])
            .unwrap()
            .to_vec(),
        // write dpi=1600 ack
        encode_long(1, 0x07, 3, SW_ID, &[0x00, 0x06, 0x40])
            .unwrap()
            .to_vec(),
        // read dpi -> 1600
        encode_long(1, 0x07, 2, SW_ID, &[0x00, 0x06, 0x40])
            .unwrap()
            .to_vec(),
        // read polling_rate -> 1ms (1000Hz)
        encode_long(1, 0x0B, 1, SW_ID, &[0x01]).unwrap().to_vec(),
        // write polling_rate=500 (2ms) ack
        encode_long(1, 0x0B, 2, SW_ID, &[0x02]).unwrap().to_vec(),
        // read polling_rate -> 2ms (500Hz)
        encode_long(1, 0x0B, 1, SW_ID, &[0x02]).unwrap().to_vec(),
    ];

    let client = Client::new(RecordingTransport::new(MockHidppTransport::new(replies)));

    client.transport().begin_step("session");
    let dpi_feat = client
        .get_feature(1, FEATURE_ADJUSTABLE_DPI)
        .unwrap()
        .unwrap();
    let rate_feat = client.get_feature(1, FEATURE_REPORT_RATE).unwrap().unwrap();

    client.transport().begin_step("probe");
    let list = client.get_dpi_list_at(1, dpi_feat, 0).unwrap();
    assert!(list.contains(1600));

    client.transport().begin_step("read dpi");
    assert_eq!(client.get_dpi_at(1, dpi_feat, 0).unwrap().dpi, 800);

    client.transport().begin_step("write dpi=1600");
    client.set_dpi_at(1, dpi_feat, 0, 1600).unwrap();

    client.transport().begin_step("read dpi");
    assert_eq!(client.get_dpi_at(1, dpi_feat, 0).unwrap().dpi, 1600);

    client.transport().begin_step("read polling_rate");
    assert_eq!(client.get_report_rate_at(1, rate_feat).unwrap(), 1);

    client.transport().begin_step("write polling_rate=500");
    client.set_report_rate_at(1, rate_feat, 2).unwrap();

    client.transport().begin_step("read polling_rate");
    assert_eq!(client.get_report_rate_at(1, rate_feat).unwrap(), 2);

    let dev = HidDeviceInfo {
        path: "mock-path-must-not-appear-in-capture".to_owned(),
        vendor_id: 0x046D,
        product_id: 0xC547,
        usage_page: 0xFF00,
        usage: 0x0002,
        interface_number: 2,
        release_number: 0x0100,
        manufacturer: Some("Logitech".to_owned()),
        product: Some("USB Receiver".to_owned()),
        serial_present: true,
        bus: "usb".to_owned(),
    };
    let capture = Capture::from_hidpp_trace(&dev, &client.transport().steps());
    let serialized = serde_json::to_string_pretty(&capture).unwrap();
    assert!(!serialized.contains("mock-path"));
    assert!(!serialized.contains("serial"));

    let report = replay::check(&m, &capture);
    assert!(report.passed, "expected replay pass, got: {report:?}");
    assert_eq!(report.steps_checked, 7);
    assert_eq!(report.steps_skipped, 1);
    assert_eq!(report.frames_checked, 8);
    assert!(report.mismatches.is_empty());
    assert!(report.errors.is_empty());
}

#[test]
fn replays_all_committed_captures_against_their_modules() {
    let root = workspace_root();
    let captures_dir = root.join("captures");
    assert!(
        captures_dir.is_dir(),
        "captures/ is missing: every module needs replay evidence"
    );

    let mut capture_files = Vec::new();
    collect_json_files(&captures_dir, &mut capture_files);
    capture_files.sort();
    assert!(
        !capture_files.is_empty(),
        "captures/ holds no capture: replay evidence must not pass vacuously"
    );

    let registry =
        Registry::load_dir(root.join("modules")).expect("Registry::load_dir should succeed");

    for cap_path in &capture_files {
        let capture = replay::load_capture_file(cap_path)
            .unwrap_or_else(|err| panic!("failed to load capture '{}': {err}", cap_path.display()));
        let rel_capture = cap_path
            .strip_prefix(&root)
            .unwrap_or(cap_path)
            .to_string_lossy()
            .replace('\\', "/");

        let module = registry
            .modules()
            .find(|m| {
                m.provenance
                    .as_ref()
                    .and_then(|p| p.capture.as_deref())
                    .is_some_and(|c| c == rel_capture)
            })
            .or_else(|| {
                let probe_dev = HidDeviceInfo {
                    path: String::new(),
                    vendor_id: capture.device.vendor_id,
                    product_id: capture.device.product_id,
                    usage_page: capture.device.usage_page,
                    usage: capture.device.usage,
                    interface_number: 0,
                    release_number: 0,
                    manufacturer: None,
                    product: None,
                    serial_present: false,
                    bus: "usb".to_owned(),
                };
                registry.match_device(&probe_dev).into_iter().next()
            })
            .unwrap_or_else(|| {
                panic!(
                    "no module in modules/ matched capture '{}' ({:04x}:{:04x})",
                    cap_path.display(),
                    capture.device.vendor_id,
                    capture.device.product_id
                )
            });

        let report = replay::check(module, &capture);
        assert!(
            report.passed,
            "capture '{}' failed replay against module '{}':\nmismatches: {:?}\nerrors: {:?}",
            cap_path.display(),
            module.id,
            report.mismatches,
            report.errors
        );
    }
}
