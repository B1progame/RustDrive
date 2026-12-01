<div align="center">

<img src="docs/banner.png" alt="RustDrive: move files to USB at the speed your hardware allows" width="100%">

<br>

[![Release](https://img.shields.io/github/v/release/B1progame/RustDrive?style=for-the-badge&color=548cff&labelColor=0e1119&label=release)](https://github.com/B1progame/RustDrive/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/B1progame/RustDrive/total?style=for-the-badge&color=34c4eb&labelColor=0e1119)](https://github.com/B1progame/RustDrive/releases)
[![CI](https://img.shields.io/github/actions/workflow/status/B1progame/RustDrive/ci.yml?style=for-the-badge&labelColor=0e1119&label=CI)](https://github.com/B1progame/RustDrive/actions)
[![License](https://img.shields.io/badge/license-MIT-9680ff?style=for-the-badge&labelColor=0e1119)](LICENSE)
![Platform](https://img.shields.io/badge/Windows-10%20%7C%2011-548cff?style=for-the-badge&labelColor=0e1119)
![Rust](https://img.shields.io/badge/built%20with-Rust-f5b042?style=for-the-badge&labelColor=0e1119)

**[Download](https://github.com/B1progame/RustDrive/releases/latest)** &nbsp;·&nbsp; **[Features](#features)** &nbsp;·&nbsp; **[Screenshots](#screenshots)** &nbsp;·&nbsp; **[How it works](#how-it-works)** &nbsp;·&nbsp; **[Build](#build-from-source)**

</div>

---

## What it is

RustDrive is a native Windows app that copies files to a USB drive as fast as the hardware allows, measures what that hardware can really do, and shows you live what your drives are doing while it works.

It exists because a plain copy is rarely limited by your PC. It is limited by **latency on thousands of small files**, **short sequential bursts**, and by **not knowing whether the port, the cable or the stick is the bottleneck**. RustDrive attacks all three.

<table>
<tr>
<td width="33%" valign="top">

### Copy
A parallel, block-pipelined copy engine with optional read-back verification, pause, resume and drag and drop.

</td>
<td width="33%" valign="top">

### Measure
A cache-bypassing benchmark that tells you whether you are at the USB 2.0, 5 Gbps or 10 Gbps ceiling, and compares your ports side by side.

</td>
<td width="33%" valign="top">

### Watch
A Live Stats page with real-time CPU, memory and per-drive read and write throughput, sampled every second.

</td>
</tr>
</table>

## Screenshots

<table>
<tr>
<td width="50%"><img src="docs/screenshots/transfer.png" alt="Transfer page, copying 47,598 files"><br><sub><b>Transfer.</b> 1.3 GB in 47,598 files, copied live.</sub></td>
<td width="50%"><img src="docs/screenshots/live-stats.png" alt="Live Stats page"><br><sub><b>Live Stats.</b> CPU, memory and per-drive throughput.</sub></td>
</tr>
<tr>
<td width="50%"><img src="docs/screenshots/benchmark.png" alt="Benchmark page"><br><sub><b>Benchmark.</b> Sequential read and write plus small files, with a port comparison.</sub></td>
<td width="50%"><img src="docs/screenshots/devices.png" alt="Devices page"><br><sub><b>Devices.</b> Removable drives appear the moment you plug them in.</sub></td>
</tr>
</table>

## Features

### Copy engine

| Technique | What it does | Why it is faster |
|---|---|---|
| **Parallel workers** | 8 files in flight by default (1 to 64) | Hides per-file latency, the main cost with many small files |
| **Large blocks** | 1 to 32 MB reads and writes (16 MB default) | Long sequential bursts keep the USB link saturated |
| **Reader/writer pipeline** | Files of 32 MB and up are read on one thread while written on another | Reading and writing overlap instead of alternating |
| **Pre-sized files** | The destination size is set before writing | Avoids growing the file cluster by cluster |
| **Largest first** | Big files are scheduled before small ones | All workers stay busy until the very end |
| **Smart skip** | Files with the same size and timestamp are not copied again | Re-running a copy only moves what changed |
| **Verify mode** | Hashes while copying, then re-reads the drive and compares | Catches silent write errors, at the cost of speed |

Also: pause and resume, cancel with cleanup of the partial file, a free-space check before the first byte is written, timestamps preserved, and drag and drop of a file or folder onto the window.

### Benchmark

* **Honest numbers.** Sequential write and read use `FILE_FLAG_NO_BUFFERING` and write-through, so the Windows cache cannot inflate the result. Test data is incompressible.
* **Three measurements.** Sequential write, sequential read, and 300 small files, which is where most drives fall apart.
* **Read the verdict, not just the number.** The result is classified and comes with advice.
* **Find your fastest port.** Label a run "Port 1", move the stick, run again as "Port 2". RustDrive keeps the comparison and marks the winner.

| Sequential read | Reads as | Typical meaning |
|---|---|---|
| under 38 MB/s | USB 2.0 class | Wrong port, hub, or a USB 2.0 stick |
| 38 to 150 MB/s | Slow drive or limited port | Often the flash itself is the limit |
| 150 to 380 MB/s | USB 3.x class | Healthy USB 3 link |
| 380 to 480 MB/s | 5 Gbps ceiling | A 5 Gbps port cannot go faster than this |
| 480 to 900 MB/s | 10 Gbps class | USB 3.2 Gen 2 |
| over 900 MB/s | Gen 2x2 or USB4 class | Fast port and fast drive |

> The class is inferred from measured speed. It tells you where the limit is, not which part of the chain causes it. Test another port or drive to find out.

### Live Stats

Processor load, memory use, and read and write throughput for any drive, sampled every second on a background thread, with 90 seconds of history. Pick a drive in the activity list to chart it. A session panel keeps a tally of data and files copied.

### Auto-update

RustDrive checks the GitHub releases of this repository on startup and every six hours. When a newer version exists, a banner offers **Update now**:

1. the installer is downloaded over HTTPS from a GitHub host only,
2. its **SHA-256** is verified against the digest GitHub publishes for the asset,
3. the Inno Setup installer runs silently, closes the app, replaces it and starts it again.

Only the version number is compared. Nothing about you or your files is sent. You can switch it off in **Settings**.

## Install

1. Download **`RustDrive-Setup-x.y.z.exe`** from the [latest release](https://github.com/B1progame/RustDrive/releases/latest).
2. Run it. It installs for your user by default, so no administrator rights are needed and the updater can replace files without a prompt.
3. Plug in a USB drive.

A portable `RustDrive-x.y.z-portable.exe` is attached to each release too. Every release lists SHA-256 checksums.

> **SmartScreen.** The executable is not code-signed, so Windows may show "Windows protected your PC" on first run. Choose **More info**, then **Run anyway**. You can verify the download against the published checksum first.

## Usage

1. Choose a **source** folder or file, or drop one on the window.
2. Choose the **target** drive. USB drives are selected automatically when plugged in.
3. Pick **Fast**, **Standard** or **Verify** and press **Start transfer**.

| Mode | Use it when |
|---|---|
| **Fast** | Default. Parallel, large blocks, pipelined. |
| **Standard** | One stream, 1 MB blocks. Gentle on old or slow drives. |
| **Verify** | The data matters. Every file is read back and checked. |

### Command line

```text
RustDrive.exe [--source <path>] [--target <drive>] [--page <name>] [--start] [--bench] [--no-skip]
```

| Flag | Effect |
|---|---|
| `--source <path>` | Preselect the source file or folder |
| `--target <drive>` | Preselect the target drive, for example `E:\` |
| `--page <name>` | Open `transfer`, `benchmark`, `stats`, `devices`, `settings` or `about` |
| `--start` | Start the transfer as soon as the window is up |
| `--bench` | Start a benchmark on the selected drive |
| `--no-skip` | Copy every file even if an identical one exists |

## How it works

```mermaid
flowchart LR
    S[Scan source] --> Q[Queue, largest first]
    Q --> W1[Worker 1]
    Q --> W2[Worker 2]
    Q --> Wn[Worker N]
    W1 --> P{File over 32 MB?}
    P -- yes --> R[Reader thread] --> B[(Block buffers)] --> Wr[Writer thread]
    P -- no --> L[Read then write loop]
    Wr --> D[(USB drive)]
    L --> D
    D -. Verify mode .-> V[Read back and compare hash]
```

```mermaid
sequenceDiagram
    participant App as RustDrive
    participant GH as GitHub Releases
    participant Inst as Inno Setup installer
    App->>GH: GET releases/latest (version only)
    GH-->>App: tag, notes, asset URL, sha256
    App->>App: newer than installed?
    App->>GH: download RustDrive-Setup-x.y.z.exe (HTTPS, GitHub hosts only)
    App->>App: verify SHA-256
    App->>Inst: run /SILENT
    Inst->>App: close, replace files
    Inst->>App: start the new version
```

### Project layout

```text
src/
  main.rs      UI shell, pages, state
  fx.rs        design tokens and drawn components (buttons, ring, charts)
  icons.rs     vector icon set, drawn with the painter
  engine.rs    copy engine
  bench.rs     benchmark and result classification
  stats.rs     live CPU, memory and drive sampler
  drives.rs    drive discovery
  updater.rs   GitHub release check, download, verify, install
installer/
  RustDrive.iss   Inno Setup script
```

## Build from source

Requirements: Windows 10 or 11, a recent stable Rust toolchain (edition 2024), and the MSVC build tools.

```powershell
git clone https://github.com/B1progame/RustDrive.git
cd RustDrive
cargo run --release
cargo test --release
```

### Build the installer

Install [Inno Setup 6](https://jrsoftware.org/isinfo.php), then:

```powershell
cargo build --release
New-Item -ItemType Directory -Force dist | Out-Null
Copy-Item target\release\rustdrive.exe dist\RustDrive.exe
ISCC.exe /DAppVersion=0.2.0 installer\RustDrive.iss
```

The installer is written to `dist\RustDrive-Setup-0.2.0.exe`.

### Publish a release

The updater looks for an asset named `RustDrive-Setup-*.exe` on the latest release, so keep that name.

```powershell
# 1. bump version in Cargo.toml, build, build the installer (above)
# 2. tag and publish
gh release create v0.3.0 dist\RustDrive-Setup-0.3.0.exe --title "RustDrive 0.3.0" --notes "What changed"
```

## Testing

`cargo test` covers the copy engine in all three modes (byte-identical output including a 40 MB file that takes the pipelined path, and a second run that skips everything), the benchmark, the version comparison, and the rule that updates only come from GitHub hosts.

On a real run, **47,598 files (1.26 GB) were copied with an identical file count and byte total, and 300 randomly chosen files matched by SHA-256**.

Set `RUSTDRIVE_FAKE_VERSION=0.1.0` to make the app believe it is older and exercise the update banner.

## Honest limits

* **No software beats your hardware.** If the port, cable or stick is the limit, RustDrive shows you where, but it cannot raise it.
* **Verify mode** uses a fast 64-bit checksum, not a cryptographic hash. It catches write errors and corruption, it is not a security measure.
* **Windows only.** The benchmark relies on Windows file flags and the UI loads Segoe UI.
* **Safely remove** the drive before unplugging it.

## Credits

Built with [egui and eframe](https://github.com/emilk/egui), [sysinfo](https://github.com/GuillaumeGomez/sysinfo), [walkdir](https://github.com/BurntSushi/walkdir), [ureq](https://github.com/algesten/ureq) and [Inno Setup](https://jrsoftware.org/isinfo.php).

## License

[MIT](LICENSE)
