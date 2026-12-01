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
<tr>
<td width="50%"><img src="docs/screenshots/transfer-pack.png" alt="Pack mode finishing 47,598 files in 2 seconds"><br><sub><b>Pack mode.</b> The same 47,598 files as one archive: 2 s, 543 MB/s average (warm cache, internal disk).</sub></td>
<td width="50%"><img src="docs/screenshots/settings.png" alt="Settings page"><br><sub><b>Settings.</b> Engine options and updates.</sub></td>
</tr>
</table>

## Features

### Copy engine

Every technique below was kept or dropped based on a measurement on real hardware (see [Measured on a real stick](#measured-on-a-real-stick)).

| Technique | What it does | Measured effect |
|---|---|---|
| **Parallel workers** | 8 files in flight by default (1 to 64) | 2,000 small files: **21.1 s with 1 task, 9.9 s with 8** |
| **Two lanes** | 2 workers take big files, the rest take small files, so a flash drive never faces a dozen large writers at once | Neutral on throughput, protects the drive from thrashing |
| **Direct I/O for large files** | Unbuffered, sector-aligned blocks, no copy through the Windows cache | Large files **80.7 to 88.6 MB/s**, steadier; also keeps RAM free |
| **Reader/writer pipeline** | Files of 32 MB and up are read on one thread while written on another | Reading and writing overlap |
| **No pre-size for small files** | Skips an extra metadata write per tiny file (big files are still pre-sized) | 2,000 files on a USB stick: **10.2 s to 7.8 s (-23%)** |
| **Native copy for small files on internal disks** | Lets Windows' own `CopyFileEx` copy tiny files when the target is not a USB drive | **~6,000 files/s versus ~1,800 files/s** for any open/write/close sequence of our own |
| **Pack mode** | Streams everything into one store-only `.zip` as a single sequential write (no per-file creation at all) | 47,598 files: **3.7 to 5.3 s versus 11 to 16 s** for the fastest regular copy |
| **Folder-grouped small files** | Small files are processed in path order | Directory entries land next to each other |
| **Smart skip** | Files with the same size and timestamp are not copied again | Re-running a copy only moves what changed |
| **Real verify** | Hashes while copying, then re-reads the file **from the drive itself** (cache bypassed) and compares | Catches write errors a cached read would hide |

`CopyFileEx` is chosen by target: it was 3x faster on an internal disk but slower on the test USB stick (14.9 to 16.5 s against 9.9 s), so USB targets use the lean manual path.

Also: pause and resume, cancel with cleanup of the partial file, a free-space check before the first byte is written, timestamps preserved, and drag and drop of a file or folder onto the window.

### Honest progress and time remaining

Byte progress lies when big files go first: 90 % of the bytes can be done while tens of thousands of small files are still waiting. RustDrive tracks big files (bytes) and small files (count) separately, measures each lane's recent speed, and reports the slower of the two. If a lane has not produced a measurement yet it says "more than ..." instead of guessing. The ring, the bar and the time left all come from the same model, so they agree. It is still an estimate, and it adapts as the speed changes.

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

RustDrive checks this repository's latest release on startup and every six hours. It does **not** use the GitHub API (which allows only 60 anonymous requests an hour and answers HTTP 403 once that is used up). It follows the `releases/latest` redirect to find the tag, then reads `SHA256SUMS.txt` published next to the installer. When a newer version exists, it is **downloaded and verified in the background** while you keep working, and a banner offers **Restart & update** when you are ready (it waits while a transfer or benchmark is running). If you turn background downloads off in **Settings**, the banner offers **Update now** instead. Either way:

1. the installer is downloaded over HTTPS from a GitHub host only,
2. its **SHA-256** is verified against `SHA256SUMS.txt` from the same release,
3. the file is checked once more right before it runs, because it sits in a temporary folder,
4. the Inno Setup installer runs silently, closes the app, replaces it and starts it again.

All network requests have timeouts, and a failed check is retried after 15 minutes instead of waiting six hours.

Only the version number is compared. Nothing about you or your files is sent. You can switch it off in **Settings**.

## Install

1. Download **`RustDrive-Setup-x.y.z.exe`** from the [latest release](https://github.com/B1progame/RustDrive/releases/latest).
2. Run it. It installs for your user by default, so no administrator rights are needed and the updater can replace files without a prompt.
3. Plug in a USB drive.

A portable `RustDrive-x.y.z-portable.exe` is attached to each release too. Every release lists SHA-256 checksums.

> **SmartScreen.** The executable is not code-signed, so Windows may show "Windows protected your PC" on first run. Choose **More info**, then **Run anyway**. You can verify the download against the published checksum first.

## Usage

1. Choose a **source** folder or file, or drop one on the window.
2. Choose the **target** drive (USB drives are selected automatically when plugged in). To save into a specific folder instead of the drive root, type it under **Save into folder** or press **Browse**; the folder is created if it does not exist, and picking a folder on another drive switches the target drive for you.
3. Pick **Fast**, **Standard**, **Verify** or **Pack (.zip)**.
4. Check the **Saves to** line under the target: it shows the exact folder or file that will be created on the drive. Press **Start transfer**. When it finishes it says **Saved to ...**, and **Open destination** opens that result in Explorer.

| Mode | Use it when |
|---|---|
| **Fast** | Default. Parallel, large blocks, pipelined. |
| **Standard** | One stream, 1 MB blocks, buffered. Gentle on old or slow drives. |
| **Verify** | The data matters. Every file is read back from the drive and checked. |
| **Pack (.zip)** | Thousands of small files. Writes one `.zip` (stored, no compression) in a single sequential stream. You get an archive instead of loose files; Explorer opens it, and folders (including empty ones) and timestamps are kept. |

### Command line

```text
RustDrive.exe [--source <path>] [--target <drive>] [--page <name>] [--start] [--bench] [--no-skip]
```

| Flag | Effect |
|---|---|
| `--source <path>` | Preselect the source file or folder |
| `--target <drive>` | Preselect the target drive, for example `E:\` |
| `--into <folder>` | Save into this folder (relative to the target drive) |
| `--mode <name>` | `fast`, `standard`, `verify` or `pack` |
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
    App->>GH: GET github.com/.../releases/latest (redirect, no API)
    GH-->>App: tag
    App->>GH: GET SHA256SUMS.txt
    GH-->>App: checksum of the installer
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
  engine.rs    copy engine (lanes, direct I/O, verify, pack runner)
  pack.rs      streaming store-only ZIP writer (Zip64) with direct I/O
  aligned.rs   sector-aligned buffers for direct I/O
  eta.rs       honest time-remaining model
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
ISCC.exe /DAppVersion=0.3.0 installer\RustDrive.iss
```

The installer is written to `dist\RustDrive-Setup-0.3.0.exe`.

### Publish a release

The updater looks for an asset named `RustDrive-Setup-*.exe` on the latest release, so keep that name.

```powershell
# 1. bump the version in Cargo.toml, build, build the installer (above)
# 2. tag and publish
gh release create v0.4.0 dist\RustDrive-Setup-0.4.0.exe --title "RustDrive 0.4.0" --notes "What changed"
```

## Testing

`cargo test` covers the copy engine in all three modes and with every trick on and off (byte-identical output for sizes that are not sector aligned, exactly aligned, mid-size and pipelined, and a second run that skips everything), the benchmark, the time-remaining model (including the "bytes are done but 40,000 small files remain" case), the version comparison, and the rule that updates only come from GitHub hosts.

Real runs:

* **47,598 files (1.26 GB)** copied with an identical file count and byte total, and **300 random files matched by SHA-256**.
* An in-app update was exercised against the real GitHub release: the update banner appears, and the installer downloads and passes its SHA-256 check.

Set `RUSTDRIVE_FAKE_VERSION=0.1.0` to make the app believe it is older and exercise the update banner.

### Measured on an internal disk

Same 47,598-file, 1.26 GB tree copied to a fresh folder on an NVMe-backed NTFS disk, tools alternated in the same time window (the PC was busy, so absolute numbers vary run to run):

| Tool | Time |
|---|---|
| `robocopy /MT:32` | 9.3 to 12.9 s |
| RustDrive Fast (8 tasks, native small-file copy) | 11 to 16 s |
| RustDrive Pack (16 readers) | **3.7 to 5.3 s** |

The archive was checked with Windows' own ZIP reader: 47,598 files and 10,470 folders, every size equal, and 300 random files identical by SHA-256. Pack mode has **not** been measured on a USB stick yet; the earlier stick figures below are for the regular modes.

### Measured on a real stick

SanDisk USB 3.2 Gen1, exFAT, 5 Gbps port. Each number is a repeated run, alternating the order of variants so cache warm-up does not favour any of them.

| Test | Result |
|---|---|
| Benchmark, sequential read | **347 MB/s** (the 5 Gbps link) |
| Benchmark, sequential write | **86 MB/s** (the flash is the limit) |
| Benchmark, small files, one at a time | **106 files/s** |
| 230 MB of large files, buffered, 8 tasks | 80.7 MB/s |
| 230 MB of large files, direct I/O | 88.6 MB/s |
| 2,000 small files, 1 task | 21.1 s |
| 2,000 small files, 8 tasks | 9.9 s |
| 2,000 small files, 8 tasks, no pre-size | 7.8 s |

Large files are capped by the stick's own write speed (about 86 MB/s), so no technique can push them much higher. Tiny files are where the engine makes the biggest difference. Individual runs on a USB stick occasionally stall for several seconds regardless of settings, which is why the comparisons use repeated runs.

## Honest limits

* **No software beats your hardware.** If the port, cable or stick is the limit, RustDrive shows you where, but it cannot raise it.
* **Verify mode** uses a fast 64-bit checksum, not a cryptographic hash. It catches write errors and corruption, it is not a security measure.
* **Pack mode** gives you an archive. Unpacking it onto a USB drive again creates the files one by one and is as slow as any other small-file copy, so use it to move data, then unpack on a fast internal disk.
* **Antivirus** (including Windows Defender) scans files as they are created and opened. That per-file cost is why thousands of tiny files are slow on every tool, and why Pack mode avoids it.
* **Windows only.** The benchmark relies on Windows file flags and the UI loads Segoe UI.
* **Safely remove** the drive before unplugging it.

## Credits

Built with [egui and eframe](https://github.com/emilk/egui), [sysinfo](https://github.com/GuillaumeGomez/sysinfo), [walkdir](https://github.com/BurntSushi/walkdir), [ureq](https://github.com/algesten/ureq) and [Inno Setup](https://jrsoftware.org/isinfo.php).

## License

[MIT](LICENSE)
