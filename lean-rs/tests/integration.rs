use lean_rs::{from_str, to_string, LeanValue};
use serde::{Deserialize, Serialize};

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Telemetry<'a> {
    #[serde(borrow)]
    host: &'a str, // Zero-copy borrowed directly from input string!
    uptime_sec: u64,
    tags: Vec<&'a str>,
    nodes: Vec<NodeInfo<'a>>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct NodeInfo<'a> {
    id: u32,
    #[serde(borrow)]
    region: &'a str,
    healthy: bool,
    load: f64,
}

#[test]
fn roundtrip_typed_and_zero_copy() {
    let data = Telemetry {
        host: "prod-east-01",
        uptime_sec: 982341,
        tags: vec!["edge", "cache", "v2"],
        nodes: vec![
            NodeInfo {
                id: 1,
                region: "us-east",
                healthy: true,
                load: 0.42,
            },
            NodeInfo {
                id: 2,
                region: "eu-west",
                healthy: false,
                load: 0.91,
            },
        ],
    };

    let encoded = to_string(&data).unwrap();
    // Produces:
    // host:prod-east-01
    // uptime_sec:982341
    // tags[3]:edge	cache	v2
    // nodes[2]:id	region	healthy	load
    //   1	us-east	T	0.42
    //   2	eu-west	F	0.91

    let decoded: Telemetry = from_str(&encoded).unwrap();
    assert_eq!(data, decoded);

    // Also works dynamically via LeanValue:
    let dyn_val: LeanValue = from_str(&encoded).unwrap();
    assert_eq!(to_string(&dyn_val).unwrap(), encoded);
}
