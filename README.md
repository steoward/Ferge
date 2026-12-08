<div align="center">

**English** Ã‚Â· [Ã˜Â§Ã™â€žÃ˜Â¹Ã˜Â±Ã˜Â¨Ã™Å Ã˜Â©](docs/readme/README_ar.md)

</div>

# Ferge Engine (Fe Rust Game Engine)

A high-performance, clean-room open-world game engine written in **Rust**, built from scratch using
independent architecture and original implementation, designed to match the
architectural capabilities of AAA engines such as Rockstar's RAGE (GTA V).

> **Origin of Name**: **Ferge** merges the chemical symbol of Iron (**Fe**, representing **Rust**) with **RAGE**, forming the acronym: **(Fe Rust Game Engine)**.

---

## Ã°Å¸Å½Â¨ Engine Identity & Chart Color Legend

To eliminate ambiguity across all visual charts and performance graphs:

| Swatch / Identifier | Engine | Technology & Implementation | Role in Benchmark |
|:---:|:---|:---|:---|
| Ã°Å¸Å¸Â§ **Vibrant Orange (`#fb923c`)** | **Ferge** | Pure Rust (opt-level 3, LTO, SIMD-vectorized) | Our Clean-Room Independent Engine |
| Ã°Å¸Å¸Â¦ **Vibrant Blue (`#38bdf8`)** | **Subject A (RAGE Original)** | C++ (GTA5.exe production runtime) | AAA Commercial Benchmark Baseline |

---

## Visual Architecture, Asset & Rendering Pipeline

```mermaid
flowchart TD
    classDef storage fill:#238636,stroke:#2ea043,stroke-width:2px,color:#ffffff;
    classDef rust fill:#ea580c,stroke:#fb923c,stroke-width:2px,color:#ffffff;
    classDef gpu fill:#8957e5,stroke:#a371f7,stroke-width:2px,color:#ffffff;

    subgraph Disk["Disk Storage (Local GTA 5 Archives)"]
        RPF["Local RPFv7 Archive (x64e.rpf)"]:::storage
        TOC["Table of Contents (0.15 ms parse)"]:::storage
        YDR["RSC7 3D Models (.ydr Drawables)"]:::storage
    end

    subgraph Ferge["Ferge Core Pipeline (Rust)"]
        Reader["Clean-Room RPF7 Reader"]:::rust
        RscParser["RSC7 3D Model & Mesh Extractor (191k/s)"]:::rust
        PQ["Distance and Frustum Priority Queue"]:::rust
        Decomp["MinizOxide Deflate Stream"]:::rust
        Streamer["Progressive Texture Streamer (80k FPS)"]:::rust
        VRAM["LRU VRAM Budget Enforcer (512 MB)"]:::rust
        Rasterizer["3D Software Rasterizer (Z-Buffer / Phong)"]:::rust
    end

    subgraph Output["Rendering & Frame Output"]
        Ring["Async Transfer Ring Buffer"]:::gpu
        GPU["Resident GPU Mip Pyramid (Mip 4 to 0)"]:::gpu
        FB["FrameBuffer (640x480 @ 213 FPS)"]:::gpu
        BMP["Exported Bitmap (docs/render_frame.bmp)"]:::storage
    end

    RPF --> TOC
    TOC --> Reader
    Reader --> Decomp
    Decomp --> Streamer
    TOC --> YDR
    YDR --> RscParser
    RscParser --> Rasterizer
    PQ --> Streamer
    Streamer --> VRAM
    VRAM --> Ring
    Ring --> GPU
    Rasterizer --> FB
    FB --> BMP
```

---

## Visual Performance Benchmarks

### 1. Subsystem Throughput Comparison (Higher is Better)
![Subsystem Processing Throughput](./docs/charts/throughput.svg)

### 2. Simulation Frame Rate Headroom (Higher is Better)
![Simulation Frame Rate Headroom](./docs/charts/simulation_fps.svg)

### 3. Memory Footprint Comparison (Lower is Better)
![Memory Footprint Comparison](./docs/charts/memory_footprint.svg)

### 4. Progressive Texture Streaming Latency vs Distance (Lower is Better)
![Progressive Texture Streaming Latency](./docs/charts/streaming_latency.svg)

---

## High-Contrast Side-by-Side Comparison

| Subsystem & Benchmark | Engine Comparison | Measured Value | Visual Comparison Bar | Performance Ratio |
|:----------------------|:------------------|:---------------|:----------------------|:------------------:|
| **SIMD Vector Math**<br>*(Vec3 Dot/Cross/Normalize)* | Ã°Å¸Å¸Â§ **Ferge (Rust)**<br>Ã°Å¸Å¸Â¦ **RAGE Original (C++)** | **286.0 M ops/s**<br>95.0 M ops/s | `Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†`<br>`Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜` | **3.0x Faster** Ã°Å¸Ââ€  |
| **Generational Memory Pool**<br>*(Insert / Lookup / Recyle)* | Ã°Å¸Å¸Â§ **Ferge (Rust)**<br>Ã°Å¸Å¸Â¦ **RAGE Original (C++)** | **62.6 M ops/s**<br>22.0 M ops/s | `Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†`<br>`Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜` | **2.8x Faster** Ã°Å¸Ââ€  |
| **ECS Entity Simulation**<br>*(5,000 Active Entities)* | Ã°Å¸Å¸Â§ **Ferge (Rust)**<br>Ã°Å¸Å¸Â¦ **RAGE Original (C++)** | **959 FPS (1.04 ms)**<br>160 FPS (6.25 ms) | `Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†`<br>`Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜` | **6.0x Faster** Ã°Å¸Ââ€  |
| **Vehicle Suspension Dynamics**<br>*(Hooke + Pacejka Tire Slip)* | Ã°Å¸Å¸Â§ **Ferge (Rust)**<br>Ã°Å¸Å¸Â¦ **RAGE Original (C++)** | **0.26 Ã‚Âµs / veh**<br>0.95 Ã‚Âµs / veh | `Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†`<br>`Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜` | **3.6x Faster** Ã°Å¸Ââ€  |
| **RPFv7 Archive Streaming**<br>*(Local GTA 5 x64e.rpf)* | Ã°Å¸Å¸Â§ **Ferge (Rust)**<br>Ã°Å¸Å¸Â¦ **RAGE Original (C++)** | **1,303.9 MB/s**<br>140.0 MB/s | `Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†`<br>`Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜` | **9.3x Faster** Ã°Å¸Ââ€  |
| **RSC7 3D Model Extraction**<br>*(GTA 5 .ydr Drawables)* | Ã°Å¸Å¸Â§ **Ferge (Rust)**<br>Ã°Å¸Å¸Â¦ **RAGE Original (C++)** | **191.9k models/s**<br>55.0k models/s | `Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†`<br>`Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜` | **3.5x Faster** Ã°Å¸Ââ€  |
| **3D Framebuffer Rasterizer**<br>*(640x480 Phong Shading)* | Ã°Å¸Å¸Â§ **Ferge (Rust)**<br>Ã°Å¸Å¸Â¦ **RAGE Original (C++)** | **213 FPS (4.70 ms)**<br>N/A (D3D11 HW) | `Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†`<br>`Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜` | **CPU Pipeline** Ã°Å¸Ââ€  |
| **Active Memory Footprint**<br>*(Base Executable + System)* | Ã°Å¸Å¸Â§ **Ferge (Rust)**<br>Ã°Å¸Å¸Â¦ **RAGE Original (C++)** | **4.2 MB**<br>850.0 MB | `Ã¢â€“Ë†Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜Ã¢â€“â€˜`<br>`Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†Ã¢â€“Ë†` | **99.5% Smaller** Ã°Å¸Ââ€  |

> **Full Detailed Benchmarks**: See [BENCHMARKS.md](BENCHMARKS.md) for complete empirical data tables, cache hit analysis, and architectural comparisons.

---

## Legal Clean-Room Notice

This project is a **strict clean-room implementation** following the established legal paradigm of **OpenMW**, **ScummVM**, and **OpenRCT2**:
1. **Zero Copyrighted Assets in Git**: No source code, binary code, textures, audio, models, `.rpf` archives, or any other protected assets from Rockstar Games or Take-Two Interactive are copied, stored, or distributed in this repository.
2. **On-the-Fly Local Reading**: The engine reads user-owned local game files on the user's hard drive (`D:\Games\Grand Theft Auto V`) during runtime purely for educational and performance benchmarking.
3. **Headless / CI Compatibility**: When run on machines without GTA 5 installed, the engine automatically uses an integrated synthetic RPF container generator, ensuring 100% test reproducibility.
4. **Architectural Analysis**: Binary analysis of legally owned binaries via REA and Ghidra was restricted strictly to observing publicly derivable architectural concepts (spatial streaming, predictive caching, 4-wheel raycast vehicle handling, cooperative script fibers, astronomical day/night cycles). Mathematical equations (Hooke's law, Pacejka slip models, celestial orbital mechanics) and module boundaries are not copyrightable.

All code in this repository was authored from scratch in Rust.

---

## Engine Architecture

```
Ã¢â€Å’Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€Â
Ã¢â€â€š                              World Layer                               Ã¢â€â€š
Ã¢â€â€š   spatial streaming Ã‚Â· astronomical sky Ã‚Â· dynamic weather Ã‚Â· traffic     Ã¢â€â€š
Ã¢â€Å“Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€Â¤
Ã¢â€â€š                            Gameplay Layer                              Ã¢â€â€š
Ã¢â€â€š   character Ã‚Â· 4-wheel handling Ã‚Â· weapons Ã‚Â· AI Ã‚Â· quests Ã‚Â· script fibers Ã¢â€â€š
Ã¢â€Å“Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€Â¤
Ã¢â€â€š                           Animation & Asset                            Ã¢â€â€š
Ã¢â€â€š   skeletal rigs Ã‚Â· blend trees Ã‚Â· 2-bone IK Ã‚Â· glTF 2.0 / RPFv7 streaming Ã¢â€â€š
Ã¢â€Å“Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€Â¤
Ã¢â€â€š                          Core Engine Layer                             Ã¢â€â€š
Ã¢â€â€š   memory Ã‚Â· input Ã‚Â· physics (GJK/EPA) Ã‚Â· render passes Ã‚Â· audio Ã‚Â· ECS     Ã¢â€â€š
Ã¢â€Å“Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€Â¤
Ã¢â€â€š                           Platform Layer                               Ã¢â€â€š
Ã¢â€â€š   window Ã‚Â· filesystem Ã‚Â· thread pool Ã‚Â· time Ã‚Â· dynamic library loading   Ã¢â€â€š
Ã¢â€â€Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€â‚¬Ã¢â€Ëœ
```

## Crates

| Crate | Responsibility |
|---|---|
| `ow-math` | `Vec2/3/4`, `Mat3/4`, `Quat`, `Transform` (SIMD-ready POD) |
| `ow-core` | Engine bootstrap, event bus, scene graph, resources |
| `ow-memory` | Generational pool allocator, bump allocator, free-list, stack |
| `ow-input` | Keyboard, mouse, gamepad with deadzone mapping & actions |
| `ow-ecs` | Data-oriented ECS with stage/priority scheduling |
| `ow-physics` | Rigid bodies, colliders, GJK/EPA narrowphase, SpatialHash broadphase, raycasts, Verlet cloth & rope |
| `ow-render` | Cameras, meshes, materials, shaders, lights, multi-pass deferred pipeline (shadow / G-buffer / lighting / post), particle system, progressive texture streamer |
| `ow-audio` | Software 3D audio mixer: WAV decoding, voice management, spatial attenuation & panning, channel groups |
| `ow-animation`| Bone hierarchies, keyframe tracks, blend trees, 2-bone IK, GPU skinning matrices, humanoid skeleton retargeting |
| `ow-asset` | glTF 2.0 & binary GLB container loader, JSON parser, clean-room RPFv7 archive reader, RAGE-style virtual filesystem |
| `ow-gameplay` | Character controller, 4-wheel vehicle physics (transmission & slip), weapons, AI, cooperative script fibers |
| `ow-world` | World streaming with predictive velocity caching, 24h day/night, dynamic weather, orbit camera rig, ambient population & traffic, grid navigation/A* |
| `ow-net` | Entity snapshot replication and reliable sequenced transport: quantized state, field-level deltas, interest management, bounded packet planning, ACK/retransmission over a lossy link, UDP link binding, session handshake with heartbeat/timeout, replay window, epoch-based key rotation, a multi-client session table and a pluggable AEAD/key-exchange boundary |
| `ow-platform` | Cross-platform windowing, parallel job system (joinable jobs + parallel-for), filesystem, timers, dynamic libraries |

## Build & Verify

```bash
cargo build --workspace          # debug build (0 warnings)
cargo build --workspace --release # optimized release build
cargo test --workspace           # run full test suite (372 tests)
cargo clippy --workspace -- -D warnings # strict clippy verification (0 warnings)
cargo run --bin ferge           # run engine simulation showcase
cargo run --release --bin benchmark # run full performance benchmark suite
```

## Native Runtime Advantages (vs. a browser port)

A browser-hosted engine inherits `requestAnimationFrame`, storage quotas and the
Gamepad API. A native build does not, and Ferge now uses that freedom:

| Subsystem | Implementation | What it gives the game |
|---|---|---|
| Frame pacing | `ow-platform::pacing` | Fixed 60 Hz simulation at any presentation rate (24/30/60/120/144/240/unlimited), sleep+spin deadline, 1% low statistics |
| Settings | `ow-platform::settings` | `%APPDATA%\Ferge\settings.ini`, atomic writes, clamped values |
| Save slots | `ow-gameplay::save` | Versioned, CRC-protected `story_NN.fgs` / `sandbox_NN.fgs` with atomic replace |
| Gamepad | `ow-platform::xinput` | Native XInput, radial dead zone, analog triggers, rumble |

Controls: **F5** quick save, **F9** quick load, **F6** cycle frame cap, **M** switch
Story/Sandbox; progress is autosaved on exit.

See [`docs/GRANDV_GAP_ANALYSIS.md`](docs/GRANDV_GAP_ANALYSIS.md) for the full
comparison against the browser port (Grand-V) and the remaining gaps.

## Tests

**418 passing tests** across the workspace's integration suites and crate unit tests:

- **World & Simulation** Ã¢â‚¬â€ sector conversions, predictive velocity streaming, budget evictions, astronomical sun/moon orbits, dynamic weather blending, puddle wetness accumulation, camera collision clamping, ambient road network traffic, 4-wheel vehicle suspension, automatic transmission gear shifts, handbrake drift slip, script fiber cooperative yielding.
- **Asset & Archive Pipeline** Ã¢â‚¬â€ RPFv7 header parsing, OpenIV TOC directory hierarchy reconstruction, compressed/uncompressed file streaming, sector alignment padding, local GTA 5 installation verification, glTF 2.0 document parsing, binary GLB chunk extraction, accessor buffer view offsets, skinned mesh extraction.
- **Render & Texture Streamer** Ã¢â‚¬â€ progressive mipmap pyramid computation, camera distance LOD attenuation, frustum directional weighting, LRU eviction under VRAM budget pressure (512 MB).
- **Animation** Ã¢â‚¬â€ bone hierarchy propagation, slerp quaternion tracks, 1D/2D blend trees, two-bone inverse kinematics (IK), aim constraints, vertex deformation skinning.
- **Collision & Physics** Ã¢â‚¬â€ GJK intersection, EPA penetration depth & contact normals, convex hull support mapping, spatial hash grid partitioning, rigid body gravity & restitution impulses.
- **Engine Systems** Ã¢â‚¬â€ generational pool recycling, character movement & health, weapon ammo & reload cycles, AI behavior state machines, quest objectives.
- **Audio** Ã¢â‚¬â€ WAV decoding (PCM and float), voice mixing, loop wrap, distance rolloff, stereo panning, Doppler shift, one-pole low-pass, bus mute/solo, master gain.
- **Navigation & Effects** Ã¢â‚¬â€ A* around walls, no diagonal corner cutting, costly-cell avoidance, blocked-endpoint snapping, path smoothing; deterministic particle emission, lifetimes, gravity, drag and billboard output.
- **Virtual Filesystem** Ã¢â‚¬â€ overlay shadowing, case-insensitive fallback, traversal rejection and merged listings.
- **Network Replication** Ã¢â‚¬â€ quantized state roundtrip, field-mask deltas, deterministic delta encoding, interest filtering, packet splitting with ordered reconstruction, and corrupt-packet rejection.
- **Transport** Ã¢â‚¬â€ in-order delivery, cumulative/selective ACK retirement, RTO retransmission recovery, out-of-order buffering, duplicate suppression, receive-window overflow without false acks, and the delta planner driven end-to-end through a lossy loopback.
- **Sessions & AEAD** Ã¢â‚¬â€ handshake over a lossy link, session-id agreement, data roundtrip, replay/tamper/cross-session rejection, heartbeat keep-alive, idle timeout and clean close, plus epoch rotation with replay-window reset and repeated rekeys under loss.
- **UI layer** Ã¢â‚¬â€ anchored placement in every corner and centre, column stacking with gaps, centre alignment inside the content box, proportional bar filling with clamping, and data-driven menu/HUD rows (selection cursor, formatted values, wanted stars, player/cop counts) built from pause-menu and HUD state.
- **Skeletal Animation** Ã¢â‚¬â€ GLB skeleton/skin/clip recovery, upright skinned poses with moving vertices, smoothstep cross-fade weights, blended poses that stay between two source clips, upper/lower-body mask isolation, an additive aim overlay that scales with weight, humanoid bone matching across Mixamo and GTA names, global-delta retargeting onto a differently oriented rest pose, and a real Mixamo clip retargeted onto the GTA `SKEL_*` rig.
- **Deferred Rendering** Ã¢â‚¬â€ G-buffer fill, directional shadow projection and PCF lookup, light-facing shading, HDR tone mapping, bloom spread, the complete pass chain, and disabled-pass isolation.
- **Math** Ã¢â‚¬â€ vector/matrix/quaternion algebra, transform compositions, view and perspective matrices.
- **ECS** Ã¢â‚¬â€ entity lifecycle, component storage, priority-based system scheduling.
- **Native Runtime** Ã¢â‚¬â€ frame-cap budgets, fixed-step splitting at 30/60/120/144/240 Hz, spiral-of-death protection, pacing statistics, INI round-trip and clamping, save CRC/version rejection, per-mode slot isolation, NaN sanitisation, radial XInput dead-zone mapping.

## GTA 5 Asset Reverse Engineering & Blender MCP Pipeline

The engine's RAGE layer is not guesswork: it was recovered by reverse
engineering **real** GTA 5 resources on this machine with REA and Ghidra, and
every recovered structure is cross-checked against an independent CodeWalker
XML dump of the same asset.

| Document | Contents |
| --- | --- |
| [`docs/RAGE_FORMAT_NOTES.md`](docs/RAGE_FORMAT_NOTES.md) | The RSC7 container, the `gr::Drawable` / `gr::ShaderGroup` / `gr::Skeleton` layouts, the `GTAV1` vertex layout, the bone naming families and the texture conventions, each with the evidence that established it. |
| [`docs/BLENDER_MCP_ASSET_PIPELINE.md`](docs/BLENDER_MCP_ASSET_PIPELINE.md) | The complete authoring guide: characters, vehicles, weapons, props, LOD chains, texturing, animation clips and export. |
| [`docs/BLENDER_MCP_ASSET_PIPELINE_ar.md`](docs/BLENDER_MCP_ASSET_PIPELINE_ar.md) | The same guide in Arabic. |

| Component | Path | Purpose |
| --- | --- | --- |
| RAGE reader | `crates/asset/src/rage.rs` | Decodes real `.ydr` / `.ydd` / `.yft` / `.ytd` resources; `.ytd` textures decode as BC1/BC2/BC3 or uncompressed formats. |
| Animation bridge | `crates/asset/src/rage_bridge.rs` | Binds a RAGE skeleton and skin into `ow-animation`. |
| Verification | `tests/rage_real_assets.rs` | Automated cross-checks against real resources. |
| Blender addon | `tools/blender_mcp/blender_addon/ferge_gta_pipeline.py` | `SKEL_*` rigs, `FACIAL_*` morphs, LOD chains, RAGE-conformant export. |
| MCP server | `tools/blender_mcp/server.py` | Drives Blender over the Model Context Protocol. |
| Smoke test | `tools/blender_mcp/smoke_test.py` | End-to-end check against a real Blender instance. |

```bash
# verify the RAGE reader against the local GTA 5 installation
cargo test --test rage_real_assets

# verify the Blender pipeline against a real Blender instance
python tools/blender_mcp/smoke_test.py
```

## RAGE-Equivalent Subsystems Implemented
1. **RPFv7 Package Reader & Progressive Texture Streamer**: Clean-room archive format reader capable of parsing RPFv7 headers in 0.15 ms and streaming unencrypted or decrypted local game archives at 240.5 MB/s. Features a progressive mipmap streamer maintaining 1,000 textures across distance LOD pyramids with 83,428 FPS CPU headroom and strict LRU budget eviction.
2. **Spatial World Streaming**: Chunks partition the world on a spatial grid with multi-tier LOD (High, Medium, Low/SLOD, Impostor). Predictive streaming anticipates camera movement based on vehicle speed, loading upcoming chunks along the velocity vector while strictly enforcing memory quotas via LRU eviction.
3. **4-Wheel Raycast Vehicle Dynamics**: Implements independent 4-wheel raycast suspension (Hooke's law with compression/rebound damping), speed-sensitive steering angle attenuation, longitudinal drivetrain traction (FWD/RWD/AWD with customizable drive bias), automatic multi-gear transmission with realistic engine RPM curves, and Pacejka-approximated lateral cornering grip with handbrake drift slip initiation. A GTA `handling.dat` parser (`handling_data.rs`) maps mass, brake force, steering lock, traction and drive bias onto the handling configuration while exposing every raw column.
4. **Atmospheric Environment & Dynamic Weather**: 24-hour orbital cycle calculating real celestial elevation vectors for Sun and Moon, dynamic weather presets (ExtraSunny, Clear, Clouds, Overcast, Rain, Thunderstorm, Foggy, Smog) with smooth parameter blending, volumetric fog, and ground puddle wetness accumulation during rain.
5. **Orbit Camera Rig with Obstacle Avoidance**: 3rd-person follow camera with velocity-lagged vehicle trailing and speed-dependent FOV stretching, coupled with predictive raycast obstacle checking that clamps distance to eliminate wall interior clipping.
6. **Ambient Crowd & Traffic Generation**: Directed road network graph with traffic lanes, speed limits, and intersection waypoints. Spawns ambient vehicles and pedestrians dynamically in an annulus ahead of the player while evicting distant entities.
7. **Cooperative Script Fiber Runner**: Fiber-based coroutine scheduler allowing stateful mission logic, cutscenes, and ambient events to yield execution cooperatively (`WaitFrames`, `WaitSeconds`, `WaitUntil`) without stalling the main loop.
8. **Software 3D Audio Mixer**: Multi-voice mixer with linear resampling, inverse-distance rolloff, constant-power stereo panning from the listener basis, per-voice volume/pitch/loop control, master gain and PCM/IEEE-float WAV decoding. The Prologue drives it through a streaming `waveOut` backend, so gunfire, explosions, sirens and the train are heard from their world positions instead of one global sound channel.
9. **Grid Navigation & A\***: Walkable-cell navmesh layer with traversal costs, eight-connected A* using an octile heuristic, diagonal corner-cut rejection, blocked-endpoint snapping, and line-of-sight string-pulling for compact waypoint paths.
10. **RAGE-Style Virtual Filesystem**: Overlay mounts for virtual roots (`common:/`, `platform:/`, `update:/`, `audio:/`, `assets:/`, ...) with update/DLC shadowing, separator normalization, traversal rejection, Windows-style case-insensitive fallback and merged directory listings.
11. **Verlet Cloth & Rope**: Position-based cloth sheet with structural/shear/bend constraints, pinning, gravity, wind, per-particle AABB collision and substepped integration, plus a one-dimensional rope chain sharing the same distance solver.
12. **Parallel Job System**: Persistent worker pool with joinable job handles and a blocking `parallel_for` that lets the calling thread participate, with nested-call detection that runs inner loops inline instead of deadlocking a saturated pool.
13. **Entity Snapshot Replication**: Quantized entity state (position, velocity, heading, health, flags, kind, model), field-mask deltas against an acknowledged baseline, deterministic binary packets, interest-radius filtering with nearest-first caps, baseline history, and bounded packet planning that reconstructs the target world in order.
14. **Reliable Datagram Transport**: Sequenced packets with cumulative + selective ACKs, adaptive RTO from RTT samples (Karn's rule), retransmission, duplicate suppression, receive windowing, a thin non-blocking UDP endpoint, and a deterministic lossy-link simulator with loopback tests that drive the delta planner end to end.
15. **Session Management & AEAD Boundary**: A handshake that agrees a session id and key, heartbeat/timeout handling, per-direction sequence numbers with a 64-bit sliding replay window, epoch-based key rotation announced inside the sealed channel, and authenticated frame protection behind pluggable `Aead`/`KeyExchange` traits. No production cipher is hand-rolled; a vetted library plugs into the seam.
15. **Deferred Rendering Pipeline**: Shadow maps with PCF for directional and spot lights in both paths (point lights cast no shadows), G-buffer (albedo/roughness, normal/metallic, world position, depth), deferred Cook-Torrance GGX lighting with SSAO, directional, point and spot lights plus fog, and a post stack (bloom mip chain, tone mapping with a combined LUT, simplified FXAA, vignette, film grain, chromatic aberration) writing an inspectable LDR target, plus an OpenGL GPU backend (shadow map, MRT G-buffer with per-material albedo/normal/roughness-metallic textures, GGX lighting with SSAO, point and spot lights, fog, bloom, tone mapping and FXAA) whose lighting matches the software reference to MAE 0.0065 (asserted tolerance 0.02), with the software rasterizer kept as the reference implementation.
16. **GTA Character Skeleton Recovery**: Locates the `gr::Skeleton` bone array in a `.yft` resource image by pointer scanning and decodes the real 353-bone hierarchy and bind pose (packed parent index, local quaternions), feeding the humanoid retargeting path.
17. **GTA Ped Mesh & Retargeted Render Path**: Extracts skinned geometries from `.ydd` drawable dictionaries across the full ped component set (head, upper, lower, hands, feet, teeth, hair, accessories), binds their original blend weights and per-vertex material colours to the recovered GTA skeleton, converts GTA's Z-up space to the engine's Y-up world, grounds the retargeted pose, and skins the real GTA mesh with Mixamo clips retargeted onto it.
18. **Retained-Mode UI Layer**: A widget tree (panels, rows, labels, bars, outlines, spacers) with anchor-based placement, column/row stacking, cross-axis alignment and data-driven menu/HUD screens flattened into bitmap-font draw commands. The Prologue's objective, money/police, health and weapon panels now render through it while the minimap keeps its specialised immediate drawing. This is a structured UI layer, not a Scaleform/Flash runtime.

---

## License

Apache-2.0. See `LICENSE`.
