# QRes.exe v1.1 static reverse-engineering notes

## Scope and provenance

- Analyzed file: `C:\Users\Administrator\Downloads\QRes\QRes\QRes.exe`
- SHA-256: `66252B80E1F62E284D60DDFC340FA7D6B651929D85360CEE0F78CC04A8C5E343`
- File size: 4,608 bytes
- PE timestamp: 2003-06-26 14:08:08 UTC (shown as 22:08:08 at UTC+8)
- Embedded identity: `QRes v1.1`, copyright Anders Kjersem
- Analysis method: static PE inspection and complete x86 disassembly; the executable was not run

`QRes.c` is a behavioral reconstruction. It is not the original
source and cannot preserve original variable names, comments, or exact source
layout after compilation stripped those details.

## PE structure

- Format: PE32, Intel i386, Windows console subsystem
- Image base: `0x00400000`
- Entry point: `0x00401B48`
- Linker version: 6.0, consistent with the Visual C++ 6.0 toolchain era
- Sections: one writable `.data` section containing both data and code
- Imports: 33 functions from `KERNEL32`, `USER32`, `GDI32`, `ADVAPI32`, and `MSVCRT`
- No exports, resources, debug directory, TLS, CLR header, certificate, or relocations
- No ASLR and no NX-compat flag; the unusual non-executable code section relied
  on pre-DEP behavior or the lack of DEP opt-in

The meaningful non-runtime APIs are:

- `EnumDisplaySettingsA`
- `ChangeDisplaySettingsA`
- `GetDC`, `ReleaseDC`, `GetDeviceCaps`
- `RegOpenKeyExA`, `RegQueryValueExA`, `RegCloseKey`
- `GetCommandLineA`, `GetVersion`

There are no network, process injection, service, persistence, file-write, or
shell-execution imports. The only persistent state change is the documented
display-mode registry update made by `ChangeDisplaySettingsA` when `/D` is not
present.

## Recovered function map

| Address | Recovered purpose |
| --- | --- |
| `0x401490` | Print `Error: <message>` |
| `0x4014A4` | Print a help option and description |
| `0x4014BB` | Print an indented detailed help line |
| `0x4014CD` | Parse a permissive signed decimal integer |
| `0x4014FF` | Parse the value after `X`, `Y`, `C`, or `R` |
| `0x40152A` | Print a `DEVMODEA` display mode |
| `0x4015D8` | Program logic: parse options and perform the action |
| `0x401B42` | Import thunk for `memset` |
| `0x401B48` | Microsoft C runtime entry point |

## Command behavior

| Switch | Recovered behavior |
| --- | --- |
| `/X:n` | Set width; if height is missing, infer `width / 4 * 3` |
| `/Y:n` | Set height; if width is missing, infer `height * 4 / 3` |
| `/C:n` | Set color depth (`dmBitsPerPel`) |
| `/R:n` | Set refresh rate (`dmDisplayFrequency`) |
| `/S` | Read current mode with `GetDeviceCaps` and print it |
| `/L` | Enumerate and print modes, starting at mode index 1 |
| `/D` | Apply dynamically; omit `CDS_UPDATEREGISTRY` |
| `/V` | Suppress the version banner |
| `/?` | Print normal help |
| `/H` | Print expanded help |

Both `/` and `-`, and both upper- and lowercase option letters, are accepted.
Values may follow `:` or one literal space. No range validation is performed.

For a mode change, QRes builds a `DEVMODEA`, tests it with
`ChangeDisplaySettingsA(..., CDS_TEST)`, then applies it with either
`CDS_UPDATEREGISTRY` or zero. If the test reports `DISP_CHANGE_NOTUPDATED`, it
also attempts a dynamic apply with flags zero.

## Notable recovered quirks

- Every program path returns exit code 0, including unsupported-mode errors.
- The result of the real apply call is ignored after a successful test; QRes
  prints `Mode Ok...` even if that second call fails.
- `/D`, `/L`, and `/S` stop the hand-written parser at their option letter, so
  they must be the last meaningful switch. For example, `/D /X:640` does not
  parse `/X`, while `/X:640 /D` does.
- Mode listing begins at index 1, omitting index 0, skips widths below 640, and
  skips entries whose reported refresh rate is 1.
- A missing dimension is always inferred as 4:3; there is no monitor aspect
  ratio detection.
- The old Windows 9x branch reads
  `HKEY_CURRENT_CONFIG\Display\Settings\RefreshRate`; the NT-family path does
  not read the registry directly.
- Refresh sentinel `-2` means `/R` was absent. On NT, QRes substitutes the
  current `VREFRESH`; on Windows 9x it leaves the frequency field unset.
- The PE places executable instructions in a section marked only read/write.
  This is obsolete and fragile under modern exploit-protection policies.

## Safety conclusion

The statically recovered behavior matches a small display-mode utility. The
binary can change the active display configuration and, unless `/D` is used,
request that Windows persist it. Static imports and reachable code show no
unrelated high-risk behavior. This is not a cryptographic guarantee of trust,
but there is no packed or hidden code in this 4,608-byte image and the full
reachable application logic is represented by the reconstruction.

## Rust refactor

The maintained implementation is now split into three parts:

- `src/qres.rs`: strict, platform-independent command parsing and exact-mode
  resolution, with unit tests.
- `src/bin/qres.rs`: the Windows CLI and process exit-code handling.
- `src/display.rs`: shared Unicode Win32 display enumeration, test, apply, and
  read-back verification.

Build and run it without the GUI feature:

```powershell
cargo build --no-default-features --bin qres
cargo run --no-default-features --bin qres -- --current
cargo run --no-default-features --bin qres -- --list
cargo run --no-default-features --bin qres -- --width 1440 --height 1080 --refresh 144
```

Dynamic application is the default. Add `--persist` only when the selected mode
should be written to Windows display settings.

The Rust implementation intentionally fixes the recovered defects: it rejects
ambiguous or repeated arguments, requires width and height together, uses the
current mode for omitted color/refresh fields, requires an exact driver mode,
enumerates from index zero, checks both the test and real apply result, reads
the mode back after changing it, and returns nonzero exit codes on failures.
