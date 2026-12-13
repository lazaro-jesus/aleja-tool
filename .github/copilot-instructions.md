# ALEJA Tool project instructions

## Project and platform

- This is a Windows-only Rust mobile device tool. Keep Windows behavior correct; Linux builds may be used for compilation but must not become the default runtime path.
- The binary entry point is `src/main.rs`. Modules are organized by protocol under `src/<protocol>/`; shared USB, partition, and device helpers belong in `src/core/`.
- Preserve both entry modes: the console menu and direct flags (`--frp`, `--watch`, `--gui`) as well as the Windows GUI/subsystem behavior.
- Code identifiers and protocol names use English. User-facing text and inline comments commonly use Spanish. Match the surrounding file's language and existing terminology.

## Read before changing

- Read the relevant module header and nearby implementations before changing protocol logic.
- Follow existing module boundaries:
  - `samsung/frp/` owns FRP workflows; `samsung/mtp.rs` and `samsung/odin.rs` own Samsung MTP/Download.
  - `adb/`, `fastboot/`, `qualcomm/`, `spreadtrum/`, `mtk/`, and `xiaomi/` own their respective protocols.
  - `core/bulk_channel.rs` owns bulk USB transport shared by protocols.
- Before adding a protocol value or sequence, search for an existing constant or implementation and update all matching call sites, documentation, and tests.

## Safety and destructive operations

- Never introduce an operation that writes flash, erases storage, changes seccfg, unlocks/locks a bootloader, or bypasses device protections unless the request explicitly requires it and the user confirms the authorization and target.
- Keep read-only operations free of write guards or state changes.
- Destructive protocol methods must validate everything before writing and require explicit confirmation (GUI confirmation window or console yes/no) before real execution. There is no dry-run mode in the project (removed 2026-12-02: the user never used it).
- Preserve explicit confirmation, affected-device/partition checks, bounds checks, `checked_*` arithmetic, and readback/restoration behavior where they already exist.
- Do not add third-party FRP APK download links or recommend a bypass source. Document uncertain hardware/Android compatibility honestly; manual FRP steps belong outside automated device writes.

## Rust conventions

- Keep the Rust 2021 edition style. Use `rustfmt` before finishing.
- Reuse `ChannelError` from `src/core/bulk_channel.rs` for shared transport/protocol failures. Choose `NotFound`, `WrongMode`, `Protocol`, `Auth`, `Usb`, or `Transfer` according to its existing meaning.
- Use checked arithmetic and size limits for addresses and protocol buffers. When parsing external/device data, reject malformed, ambiguous, truncated, or overflowed input rather than silently accepting it.
- Keep session state explicit and use RAII/destructors or existing close/drop patterns for device and port resources.
- Preserve public APIs unless a change is explicitly required. Add focused unit tests for new pure parsing/classification logic and regressions.
- Do not duplicate bulk transfer or USB discovery logic already in `core/bulk_channel.rs` or `core/usb_monitor.rs`.

## GUI and threading

- Do not run blocking device operations, USB transfers, or sleep-heavy protocol work on the egui UI thread.
- Follow `src/gui/app.rs`: start jobs with `spawn_job`, send progress through its channel, and consume messages in the frame loop.
- Keep panel state in the matching `panels_*.rs` file and keep protocol implementation in its protocol module.

## Validation

- Run the smallest relevant test command first:
  - `cargo test <test_name>` for a focused unit test.
  - `cargo test` for a broad suite.
- For every Rust change, at minimum run `cargo fmt --check` and `cargo check`.
- Use `cargo build` for changes affecting startup, Windows console handling, GUI dependencies, or packaging.
- Do not claim hardware verification when no real device testing was possible. Preserve existing "not tested on hardware" caveats and add a new caveat when behavior is only model/parsing-based.

## Graphify

- `graphify-out/graph.json` and `graphify-out/GRAPH_REPORT.md` are a structural index of the Rust code, not a source of truth. For broad architecture questions, use the local Graphify CLI (`graphify query`, `graphify path`, or `graphify explain`) when available, then verify findings against source files.
- Rebuild the graph after structural code changes with `graphify extract . --code-only --cargo`. Keep extraction code-only; do not send project files to a semantic model.
- Do not remove or hide warnings; investigate whether a change introduces a new warning. The existing repository already has a baseline of dead-code warnings.
