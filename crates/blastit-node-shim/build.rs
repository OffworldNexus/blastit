//! SPIKE (ADR-0018 S0), not shipped: the link arguments a Node-API addon needs,
//! emitted only for the `node` feature.

fn main() {
    if std::env::var_os("CARGO_FEATURE_NODE").is_some() {
        napi_build::setup();
    }
}
