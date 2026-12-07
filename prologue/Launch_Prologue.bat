@echo off
title Ferge Engine - Prologue: Ludendorff 2004
color 0B
cd /d "%~dp0.."
cls
echo ================================================================================
echo    LAUNCHING FERGE ENGINE: PROLOGUE - LUDENDORFF 2004
echo ================================================================================
echo Engine : Clean-Room Rust 64-bit (release, LTO)
echo Package: ferge-prologue (standalone game crate)
echo Mission: cold open, bank heist, blizzard shootout, train crash
echo --------------------------------------------------------------------------------
echo.

if not exist "target\release\ferge-prologue.exe" (
    echo [BUILD] Compiling ferge-prologue in release mode...
    cargo build --release -p ferge-prologue
    if errorlevel 1 (
        echo [ERROR] Failed to compile ferge-prologue!
        pause
        exit /b %errorlevel%
    )
)

if not exist "prologue\assets\generated\level.json" (
    echo [INFO] No Blender level found - the procedural Ludendorff will be used.
    echo        Run: python prologue\tools\build_assets.py
    echo.
)

"target\release\ferge-prologue.exe"

if errorlevel 1 (
    echo.
    echo [WARN] The game exited with code %errorlevel%.
    pause
)
