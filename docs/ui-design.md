# WaOS Shell UI Design Language

This document captures the visual design language, platform ergonomics, and Waft implementation rules for the WaOS shell (`apps/waos/`).

## Core Aesthetic

1. **Essential UI only — zero decorative or redundant chrome.**
   - Mirror the codebase rule ("Essential complexity only"): every pixel, label, and control must earn its space.
   - **Express each state once.** Do not repeat the same signal across multiple indicators, counters, filter chips, or subtitles. For example, a running app is shown solely by the subtle status dot on its icon—not repeated as `"1 running"` in the toolbar, a `"Running (1)"` chip, and a `"Running"` text label underneath the icon.
   - Avoid instructional footers, marketing copy, or decorative badges. Let native affordances (hover, selection, right-click / long-press, standard icons) speak for themselves.

2. **Quiet, native Cupertino foundation across all form factors.**
   - Build one coherent WaOS visual language on top of `waft-cupertino` rather than maintaining disjoint themes per platform.
   - Follow system Light and Dark appearance dynamically via `WaosTheme::from_context(app, context)` (`CupertinoTheme::brightness_of`). Never hardcode a fixed brightness.
   - Use neutral surfaces, hairline dividers, restrained hover/selection fills, and reserve the accent color strictly for active selection and primary confirmations.

3. **Native widgets and platform physics first.**
   - Always prefer real Waft / `waft-cupertino` widgets (`CustomScrollView`, `CupertinoScrollbar`, `CupertinoSearchTextField`, `CupertinoButton`, `CupertinoActionSheet`, `CupertinoAlertDialog`, `CupertinoActivityIndicator`) and native OS windowing (`MacosTitleBar::Hidden`, `WindowBackground::Blurred`) over hand-rolled approximations. Scrolling inertia, text selection, modal barriers, and touch/trackpad feel matter as much as static appearance.

## Visual Grammar

- **App icons**: Apple continuous superellipse (`ClipRSuperellipse` with corner ratio `0.225` and `RoundedSuperellipseBorder` foreground hairline rim + subtle drop shadow). Live running state is a single corner dot; launching state is a frosted `CupertinoActivityIndicator` overlay inside the icon—never shift tile heights between states.
- **Typography**: `CupertinoTextThemeData` defaults to `-0.41` letter spacing (calibrated for iOS 17pt). Always set `.letter_spacing(0.0)` on desktop/compact 11–14pt labels and `-0.1` on titles so text stays crisp and uncrowded.
- **Toolbar & chrome**:
  - **Desktop (macOS)**: Native 52pt unified titlebar (`MacosTitleBar::Hidden { height: 52.0 }`) over `WindowBackground::Blurred` vibrancy, generous clearance past the traffic lights (`92pt`), draggable spacer with native double-click zoom/minimize, subtle hover-only toolbar icon buttons (no loud solid blue pill buttons in the toolbar).
  - **Desktop permission prompts**: Borderless `AlwaysOnTop` transparent window (`300×268`, `decorations: false`, `shadow: true`) styled like a native macOS TCC alert card (`ClipRSuperellipse` + `RoundedSuperellipseBorder`), draggable by its surface, `Enter` to allow / `Esc` to deny.
  - **Phone & Tablet (Deck)**: Safari-style shell with embedded guest tabs, native touch gestures and spring transitions, reusing the shared `AppGrid` / `AppTile` and modal `CupertinoAlertDialog` for in-window permission prompts.

## Waft Implementation Rules & Gotchas

1. **Install the bundled Cupertino icon font at startup**: call `waft_cupertino::install_cupertino_icon_font(app)` before building any `CupertinoIcons::*` glyph, or icons will render blank.
2. **Disable the checked-mode ribbon**: always pass `.debug_show_checked_mode_banner(false)` on `CupertinoApp`.
3. **Avoid `CupertinoPageRoute` backdrop tint on transparent/vibrant windows**: `CupertinoPageRoute` paints `K_CUPERTINO_PAGE_TRANSITION_BARRIER_COLOR` (`0x18000000`) behind the route unless `.fullscreen_dialog(app, true)` is set. Without it, transparent borderless cards show gray corner triangles and vibrancy windows appear dimmed.
4. **Match border shape to clip shape**: when clipping a card or icon with `ClipRSuperellipse`, paint its border with `ShapeDecoration(RoundedSuperellipseBorder)` at `DecorationPosition::Foreground` rather than `BoxDecoration::border_radius` (circular corners do not match continuous superellipse curvature).
5. **Structure shell code as `logic/` + `ui/` + `host/`**: keep pure view-models, filtering, and keyboard/layout math in `apps/waos/src/logic/` with deterministic unit tests; keep Waft widget trees in `apps/waos/src/ui/`; keep OS windowing and capability wiring in `apps/waos/src/host/`.
6. **Verify UI changes visually**: inspect live debug builds with `cargo waft ext --app <PID> tree / layout / screenshot -o <path>` alongside `cargo test -p waos-app` widget tests.
