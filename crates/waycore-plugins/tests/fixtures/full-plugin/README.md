This fixture exercises the complete component interface through the normal host
selection and dispatch paths. From the repository root:

```sh
fixture="$PWD/crates/waycore-plugins/tests/fixtures/full-plugin"
cargo build --manifest-path "$fixture/Cargo.toml" --target wasm32-unknown-unknown --release
wasm-tools component new \
  "$fixture/target/wasm32-unknown-unknown/release/waycore_component_api_test.wasm" \
  -o "$fixture/target/fixture.wasm"
WAYCORE_TEST_COMPONENT="$fixture/target/fixture.wasm" \
  cargo test -p waycore-plugins --test component -- --ignored
```
