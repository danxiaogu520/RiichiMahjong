//! Native Tenhou replay parser supporting `.mjlog` XML (plain/gzip) and `tenhou.net/6` JSON (plain/gzip/URL).

mod json;
mod xml;

pub use json::{parse_json, parse_json_bytes};
pub use xml::{parse_xml, parse_xml_bytes};
