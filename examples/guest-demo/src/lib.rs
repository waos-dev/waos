//! End-to-end WASI 0.3 demo component exercising:
//! - `wasi:cli/{environment,stdout,run}`
//! - `wasi:clocks/{monotonic-clock,system-clock}`
//! - `wasi:random/random`
//! - `wasi:filesystem/{preopens,types}` (including live revocation when `--wait` is passed)

wit_bindgen::generate!({
    inline: "
        package waos:demo;
        world demo {
            import wasi:cli/environment@0.3.0;
            import wasi:cli/stdout@0.3.0;
            import wasi:clocks/monotonic-clock@0.3.0;
            import wasi:clocks/system-clock@0.3.0;
            import wasi:random/random@0.3.0;
            import wasi:filesystem/types@0.3.0;
            import wasi:filesystem/preopens@0.3.0;
            export wasi:cli/run@0.3.0;
        }
    ",
    path: [
        "../../bridges/wasi-cli/wit/wasi-cli",
        "../../bridges/wasi-clocks/wit/wasi-clocks",
        "../../bridges/wasi-random/wit/wasi-random",
        "../../bridges/wasi-fs/wit/wasi-filesystem",
    ],
    world: "waos:demo/demo",
    generate_all,
});

use wasi::cli::{environment, stdout};
use wasi::clocks::{monotonic_clock, system_clock};
use wasi::filesystem::preopens;
use wasi::filesystem::types::{Descriptor, DescriptorFlags, OpenFlags, PathFlags};
use wasi::random::random;

struct DemoApp;

impl exports::wasi::cli::run::Guest for DemoApp {
    async fn run() -> Result<(), ()> {
        let start = monotonic_clock::now();
        let args = environment::get_arguments();
        let env_vars = environment::get_environment();
        let wall = system_clock::now();
        let token = random::get_random_u64();

        println_line(&format!("[demo] args = {args:?}")).await;
        println_line(&format!("[demo] env  = {env_vars:?}")).await;
        println_line(&format!("[demo] wall = {}s  random = 0x{token:016x}", wall.seconds)).await;

        let dirs = preopens::get_directories();
        if let Some((root, _)) = dirs.into_iter().find(|(_, p)| p == "/") {
            let (stream, done) = root.read_directory();
            let entries = stream.collect().await;
            let _ = done.await;
            let names: Vec<String> = entries
                .into_iter()
                .map(|e| format!("/{}", e.name))
                .collect();
            println_line(&format!("[demo] mounts = {names:?}")).await;

            if let Ok(home) = root
                .open_at(
                    PathFlags::empty(),
                    "home".to_owned(),
                    OpenFlags::DIRECTORY,
                    DescriptorFlags::READ
                        | DescriptorFlags::WRITE
                        | DescriptorFlags::MUTATE_DIRECTORY,
                )
                .await
            {
                let wait_for_revoke = args.iter().any(|a| a == "--wait");
                exercise_filesystem(&home, token, wait_for_revoke).await?;
            }
        }

        let elapsed_ms = monotonic_clock::now().saturating_sub(start) / 1_000_000;
        println_line(&format!("[demo] done in {elapsed_ms}ms")).await;
        Ok(())
    }
}

async fn exercise_filesystem(
    home: &Descriptor,
    token: u64,
    wait_for_revoke: bool,
) -> Result<(), ()> {
    let flags = DescriptorFlags::READ | DescriptorFlags::WRITE;
    let file = match home
        .open_at(PathFlags::empty(), "demo.txt".to_owned(), OpenFlags::CREATE, flags)
        .await
    {
        Ok(f) => f,
        Err(err) => {
            println_line(&format!("[demo] open /home/demo.txt failed: {err:?}")).await;
            return Err(());
        }
    };

    let payload = format!("hello from waos4! token=0x{token:016x}\n");
    write_all(&file, payload.as_bytes()).await?;
    let content = read_all(&file).await?;
    println_line(&format!("[demo] 1st read /home/demo.txt => {}", content.trim())).await;

    if wait_for_revoke {
        println_line("[demo] sleeping 150ms via wasi:clocks/monotonic-clock...").await;
        monotonic_clock::wait_for(150_000_000).await;
        match read_all(&file).await {
            Ok(again) => {
                println_line(&format!("[demo] 2nd read succeeded => {}", again.trim())).await;
            }
            Err(()) => {
                println_line("[demo] 2nd read blocked (capability revoked while running!)").await;
                return Err(());
            }
        }
    }
    Ok(())
}

async fn write_all(file: &Descriptor, bytes: &[u8]) -> Result<(), ()> {
    let (mut writer, stream) = wit_stream::new::<u8>();
    let done = file.write_via_stream(stream, 0);
    writer.write_all(bytes.to_vec()).await;
    drop(writer);
    done.await.map_err(|_| ())
}

async fn read_all(file: &Descriptor) -> Result<String, ()> {
    let (stream, done) = file.read_via_stream(0);
    let bytes = stream.collect().await;
    done.await.map_err(|_| ())?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

async fn println_line(line: &str) {
    let (mut writer, stream) = wit_stream::new::<u8>();
    let done = stdout::write_via_stream(stream);
    let mut bytes = line.as_bytes().to_vec();
    bytes.push(b'\n');
    writer.write_all(bytes).await;
    drop(writer);
    let _ = done.await;
}

export!(DemoApp);
