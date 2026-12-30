//! Native Mahjong Soul replay parser supporting both Protobuf (`ResGameRecord` / `Wrapper` /
//! `GameDetailRecords`, v0 `records` and v210715 `actions`) and decoded JSON (plain or gzip).

mod convert;
mod json;
mod proto;

pub(super) use json::parse_value;
pub use json::{parse_json, parse_json_bytes};
pub use proto::parse_protobuf;
pub(super) use proto::parse_protobuf_with_limit;
