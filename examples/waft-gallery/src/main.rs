//! Waft Cupertino Gallery running natively as a WaOS4 WebAssembly component via `wasdk-adapter-waft`.

#[wasdk::main]
async fn main() {
    wasdk_adapter_waft::run(|app| {
        let opening = std::env::var("GALLERY_ENTRY")
            .ok()
            .and_then(|name| cupertino_gallery_lib::Entry::from_name(&name));
        cupertino_gallery_lib::run_gallery(app, opening);
    })
    .await;
}
