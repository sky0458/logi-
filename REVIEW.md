# v0.2.0 development review

- Base: d909e7b (v0.1.1 user verified C52B through Hub). Core HID++ report and feature logic preserved; formatting changes only in protocol.rs.
- Device layer: reused API and handles on healthy polls; rebuild on failure; refresh feature index each time. Normal Easy-Switch absence (0x09/timeout before write) uses regular offline polling, while actual repair errors back off. Physical edge cases remain unverified.
- Concurrency: GUI and worker communicate with channels; one session-local named mutex rejects competing v0.2.0 CLI device commands. Old binaries and third-party utilities do not participate.
- Configuration: validated before replacement, migration creates backup; failed save keeps current configuration. Registry changes are rolled back on failed config writes on a best-effort basis; exact registry/Windows policy behavior needs real-machine verification.
- Logging: bounded rotation, no input capture; session-local counters; notification defaults off.
- First CI (47266732210): 14 tests, release build and smoke passed, formatting/lint gate failed; artifact not a validated release. Corrected lint issues, formatted sources using CI rustfmt output, committed generated lockfile and moved gates before upload.
- Narrow Clippy exemption only for coordinate-oriented Win32 control helper; no global lint suppression.
- Remaining gaps: GUI smoke is not real interaction validation; CLI status reports only worker presence; no full fake-HID integration test for Windows session reopen/worker shutdown; real resource benchmarks, restart after sleep, high DPI, startup policy, multi-receiver ambiguities and hardware reconnect require acceptance. Log/notification interaction and full single-instance behavior have not been exercised on real machines. Do not merge or release without acceptance.
