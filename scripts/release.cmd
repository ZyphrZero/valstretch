@echo off
setlocal EnableExtensions EnableDelayedExpansion

set "SKIP_TESTS=0"
set "JOBS=0"
set "EXIT_CODE=0"
set "PUSHED=0"
set "STAGING_DIR="

rem Resolve the repository before SHIFT changes %0.
for %%I in ("%~dp0..") do set "REPO_ROOT=%%~fI"

:parse_args
if "%~1"=="" goto args_done
if /I "%~1"=="-SkipTests" (
    set "SKIP_TESTS=1"
    shift
    goto parse_args
)
if /I "%~1"=="-Jobs" (
    if "%~2"=="" goto invalid_jobs
    set "JOBS=%~2"
    shift
    shift
    goto parse_args
)
if /I "%~1"=="-h" goto usage
if /I "%~1"=="--help" goto usage
if /I "%~1"=="/?" goto usage
echo Unknown argument: %~1
goto usage_error

:args_done
for /f "delims=0123456789" %%A in ("%JOBS%") do goto invalid_jobs
if %JOBS% GTR 256 goto invalid_jobs

set "CARGO_TOML=%REPO_ROOT%\Cargo.toml"
set "VERSION="
for /f "tokens=3" %%V in ('findstr.exe /B /C:"version = " "%CARGO_TOML%"') do if not defined VERSION set "VERSION=%%~V"
if not defined VERSION (
    echo Could not read package version from Cargo.toml.
    set "EXIT_CODE=1"
    goto cleanup
)

set "PACKAGE_NAME=valstretch-%VERSION%-windows-x64"
set "DIST_DIR=%REPO_ROOT%\dist"
set "STAGING_ROOT=%DIST_DIR%\.staging"
set "WORK_DIR=%STAGING_ROOT%\%PACKAGE_NAME%-%RANDOM%-%RANDOM%\%PACKAGE_NAME%"
for %%I in ("%WORK_DIR%\..") do set "STAGING_DIR=%%~fI"
set "ZIP_PATH=%DIST_DIR%\%PACKAGE_NAME%.zip"
set "CHECKSUMS_PATH=%DIST_DIR%\SHA256SUMS.txt"
set "EXE_SOURCE=%REPO_ROOT%\target\dist\valstretch.exe"
set "EXE_DEST=%WORK_DIR%\valstretch.exe"

where.exe cargo.exe >nul 2>&1
if errorlevel 1 (
    echo cargo.exe was not found in PATH.
    set "EXIT_CODE=1"
    goto cleanup
)
where.exe tar.exe >nul 2>&1
if errorlevel 1 (
    echo tar.exe was not found in PATH.
    set "EXIT_CODE=1"
    goto cleanup
)
where.exe certutil.exe >nul 2>&1
if errorlevel 1 (
    echo certutil.exe was not found in PATH.
    set "EXIT_CODE=1"
    goto cleanup
)

pushd "%REPO_ROOT%"
if errorlevel 1 (
    echo Could not enter repository directory: %REPO_ROOT%
    set "EXIT_CODE=1"
    goto cleanup
)
set "PUSHED=1"

echo Checking Rust formatting...
cargo fmt --all -- --check
if errorlevel 1 (
    set "EXIT_CODE=!ERRORLEVEL!"
    echo Rust formatting check failed with exit code !EXIT_CODE!.
    echo Run "cargo fmt --all", review the changes, and rerun release.cmd.
    goto cleanup
)

if "%SKIP_TESTS%"=="0" (
    echo Running core library tests...
    if "%JOBS%"=="0" (cargo test --locked --no-default-features --lib) else (cargo test --locked --no-default-features --lib --jobs %JOBS%)
    if errorlevel 1 (
        set "EXIT_CODE=!ERRORLEVEL!"
        echo cargo test --lib failed with exit code !EXIT_CODE!.
        goto cleanup
    )
    echo Running binary tests...
    if "%JOBS%"=="0" (cargo test --locked --bin valstretch -- --test-threads=1) else (cargo test --locked --bin valstretch --jobs %JOBS% -- --test-threads=1)
    if errorlevel 1 (
        set "EXIT_CODE=!ERRORLEVEL!"
        echo cargo test --bin valstretch failed with exit code !EXIT_CODE!.
        goto cleanup
    )
)

echo Building dist profile...
if "%JOBS%"=="0" (cargo build --locked --profile dist --bin valstretch) else (cargo build --locked --profile dist --bin valstretch --jobs %JOBS%)
if errorlevel 1 (
    set "EXIT_CODE=!ERRORLEVEL!"
    echo cargo build --profile dist failed with exit code !EXIT_CODE!.
    goto cleanup
)

if not exist "%EXE_SOURCE%" (
    echo Release executable not found: %EXE_SOURCE%
    echo Check that Cargo outputs to "%REPO_ROOT%\target", then rerun release.cmd.
    set "EXIT_CODE=1"
    goto cleanup
)

if not exist "%DIST_DIR%" mkdir "%DIST_DIR%"
if errorlevel 1 (
    echo Could not create dist directory: %DIST_DIR%
    set "EXIT_CODE=1"
    goto cleanup
)

if exist "%ZIP_PATH%" del /F /Q "%ZIP_PATH%"
if exist "%ZIP_PATH%" (
    echo Could not remove existing ZIP: %ZIP_PATH%
    set "EXIT_CODE=1"
    goto cleanup
)
if exist "%CHECKSUMS_PATH%" del /F /Q "%CHECKSUMS_PATH%"
if exist "%CHECKSUMS_PATH%" (
    echo Could not remove existing checksums: %CHECKSUMS_PATH%
    set "EXIT_CODE=1"
    goto cleanup
)

mkdir "%WORK_DIR%"
if errorlevel 1 (
    echo Could not create staging directory: %WORK_DIR%
    set "EXIT_CODE=1"
    goto cleanup
)
copy /Y "%EXE_SOURCE%" "%EXE_DEST%" >nul
if errorlevel 1 (
    echo Could not stage release executable: %EXE_SOURCE%
    set "EXIT_CODE=1"
    goto cleanup
)

tar.exe -a -c -f "%ZIP_PATH%" -C "%STAGING_DIR%" "%PACKAGE_NAME%"
if errorlevel 1 (
    set "EXIT_CODE=!ERRORLEVEL!"
    echo ZIP creation failed with exit code !EXIT_CODE!.
    goto cleanup
)

call :compute_sha256 "%EXE_DEST%" EXE_HASH
if errorlevel 1 (
    echo Could not calculate executable SHA256.
    set "EXIT_CODE=1"
    goto cleanup
)
call :compute_sha256 "%ZIP_PATH%" ZIP_HASH
if errorlevel 1 (
    echo Could not calculate ZIP SHA256.
    set "EXIT_CODE=1"
    goto cleanup
)

>"%CHECKSUMS_PATH%" echo(!EXE_HASH!  %PACKAGE_NAME%/valstretch.exe
>>"%CHECKSUMS_PATH%" echo(!ZIP_HASH!  %PACKAGE_NAME%.zip
if errorlevel 1 (
    echo Could not write checksums: %CHECKSUMS_PATH%
    set "EXIT_CODE=1"
    goto cleanup
)

echo Release output:
echo   %ZIP_PATH%
echo   %CHECKSUMS_PATH%
echo SHA256:
type "%CHECKSUMS_PATH%"
goto cleanup

:compute_sha256
set "HASH_VALUE="
for /f "tokens=*" %%H in ('certutil.exe -hashfile "%~1" SHA256 2^>nul ^| findstr.exe /R /I /X "[0-9A-F][0-9A-F]*"') do set "HASH_VALUE=%%H"
if not defined HASH_VALUE exit /B 1
set "%~2=%HASH_VALUE%"
exit /B 0

:invalid_jobs
echo -Jobs requires an integer in the range 0..256.
goto usage_error

:usage
echo Usage: scripts\release.cmd [-SkipTests] [-Jobs N]
exit /B 0

:usage_error
echo Usage: scripts\release.cmd [-SkipTests] [-Jobs N]
exit /B 2

:cleanup
if defined STAGING_DIR if exist "!STAGING_DIR!" rmdir /S /Q "!STAGING_DIR!"
if defined STAGING_DIR if exist "!STAGING_DIR!" (
    echo Could not remove staging directory: !STAGING_DIR!
    if "!EXIT_CODE!"=="0" set "EXIT_CODE=1"
)
if defined STAGING_ROOT if exist "!STAGING_ROOT!" rmdir "!STAGING_ROOT!" 2>nul
if "!PUSHED!"=="1" popd
exit /B !EXIT_CODE!
