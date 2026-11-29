//! `examples/waft-image`, a Waft app over `wasdk-adapter-waft` that draws a PNG of its own bytes
//! with Waft's `Image::memory`, under the test shell: the bytes reach the shell's image codecs, its
//! picture decodes there at its full size, by the hardware codecs where the shell has them and into
//! the program's memory where it has none, and the window's picture is the colour the codecs
//! decoded. It is a debug build of Waft, slow to start, and draws, so it runs where the engine
//! makes hardware buffers, on Apple's systems.

use std::path::Path;
use std::sync::Arc;

use waos_engine::{
    AppInstance, Engine, ProgramEnd, ProgramEnvironment, ProgramOutput, ProgramView,
};

use crate::test_shell::engine_with_shell;
use crate::test_shell::image_codecs::{
    Asked, ImageAnswers, ImageFacts, OpenedFrom, TestImageCodecs,
};
use crate::test_shell::{DISPLAY, RecordedOutput, TestShell, config, pixel_of, within};

/// The length of the program's PNG, `examples/waft-image/src/red.png`.
const PNG_BYTES: usize = 73;

/// The colour the shell's codecs decode every pixel in, as the bytes of an RGBA pixel.
const DECODED: [u8; 4] = [40, 200, 90, 255];

/// That colour as the bytes of the window's picture lie: blue, green, red, alpha.
const DECODED_BGRA: [u8; 4] = [90, 200, 40, 255];

#[test]
fn a_memory_image_decodes_by_the_hardware_codecs_and_draws() {
    let shell = TestShell::new();
    let engine = engine_with_shell(config(), shell.shell(), shell.device_with_fonts()).unwrap();
    shell.image_codecs.answer_with(answers());
    let (running, view) = run(&engine, &shell);
    shell
        .changes
        .wait_until("the window shows the decoded colour", || {
            middle_of(&view) == Some(DECODED_BGRA)
        });
    assert_eq!(shell.image_codecs.asked(), decoded(true));
    end(&running, &view);
}

#[test]
fn a_memory_image_decodes_into_the_programs_memory_without_hardware_codecs_and_draws() {
    let codecs = Arc::new(TestImageCodecs::without_hardware());
    codecs.answer_with(answers());
    let shell = TestShell::new();
    let mut device = shell.device_with_fonts();
    device.image_codecs = Some(Box::new(Arc::clone(&codecs)));
    let engine = engine_with_shell(config(), shell.shell(), device).unwrap();
    let (running, view) = run(&engine, &shell);
    shell
        .changes
        .wait_until("the window shows the decoded colour", || {
            middle_of(&view) == Some(DECODED_BGRA)
        });
    assert_eq!(codecs.asked(), decoded(false));
    end(&running, &view);
}

/// Waft-image running on `engine`, over `shell`, and its window's view, once it has arrived.
fn run(engine: &Engine, shell: &TestShell) -> (AppInstance, ProgramView) {
    let program = engine
        .load(
            Path::new(waos_test_programs::WAFT_IMAGE),
            &waos_test_programs::code_of(waos_test_programs::WAFT_IMAGE),
        )
        .unwrap();
    let output = Arc::new(RecordedOutput::default());
    let environment = ProgramEnvironment {
        output: Some(Arc::clone(&output) as Arc<dyn ProgramOutput>),
        ..ProgramEnvironment::default()
    };
    let running = engine.run(&program, environment).unwrap();
    let view = within(shell.headless.view(0))
        .and_then(|shown| shown.view())
        .expect("waft-image asks for its window");
    (running, view)
}

/// What the shell's codecs answer: a PNG of 4 by 4, its pixels `DECODED`.
fn answers() -> ImageAnswers {
    ImageAnswers {
        decoded_formats: vec!["image/png".to_owned()],
        opened: Ok(ImageFacts::still("image/png", 4.0, 4.0)),
        pixels: Ok(DECODED),
        ..ImageAnswers::default()
    }
}

/// The program's PNG opened from its bytes, and its one frame decoded at its full size, by the
/// hardware codecs where `hardware`.
fn decoded(hardware: bool) -> Vec<Asked> {
    vec![
        Asked::Open {
            program: "waft-image".to_owned(),
            from: OpenedFrom::Bytes(PNG_BYTES),
        },
        Asked::Decode {
            index: 0,
            max_size: None,
            hardware,
        },
    ]
}

/// The middle pixel of what `view` shows, once it shows a picture of the screen's size.
fn middle_of(view: &ProgramView) -> Option<[u8; 4]> {
    let picture = view.picture().expect("the screenshot is drawn")?;
    assert_eq!(
        (picture.width, picture.height),
        (DISPLAY.width, DISPLAY.height)
    );
    Some(pixel_of(
        &picture,
        DISPLAY.width as usize / 2,
        DISPLAY.height as usize / 2,
    ))
}

/// Closes the window, which ends the program.
fn end(running: &AppInstance, view: &ProgramView) {
    view.close_requested();
    let end = within(running.ended());
    assert!(matches!(end, ProgramEnd::Returned(Ok(()))), "{end:?}");
}
