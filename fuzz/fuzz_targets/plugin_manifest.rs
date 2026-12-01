#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    aox_fuzz::parse_plugin_manifest(data);
});
