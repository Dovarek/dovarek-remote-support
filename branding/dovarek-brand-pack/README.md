# Dovarek brand asset pack

Prepared for the branded RustDesk remote-desktop client. Based on the current
Dovarek mark (brushed-silver "D" with two red slanted bars on black). There is no
original vector of the logo, so the SVG files are simplified redraws.

| File | Format | Size(s) | Notes |
|---|---|---|---|
| dovarek-logo.png | PNG, transparent | 512 x 512 | Transparent-background mark. Black background removed; red glow kept as soft semi-transparent edges. The dark 3D side face of the "D" was lightened slightly so it does not read as a hole on light backgrounds. |
| dovarek-logo-dark.png | PNG, solid black | 512 x 512 | Original mark on black, unchanged. |
| dovarek-logo.svg | SVG (vector) | scalable (viewBox 512 x 512) | **Simplified flat vector redraw**, traced by eye from the 512 px raster. Silver/grey gradient "D" plus two red parallelogram bars. No glow, no brushed texture, no 3D side face. |
| dovarek-wordmark.svg | SVG (vector) | 1608 x 512 | Mark + "DOVAREK". Transparent background, near-black text (#050810) for light backgrounds. Text converted to outlines (Montserrat Bold). |
| dovarek-wordmark-light.svg | SVG (vector) | 1608 x 512 | Same wordmark, light text (#E6E9EF) on near-black (#050810), for dark backgrounds. |
| dovarek-wordmark-dark.svg | SVG (vector) | 1608 x 512 | Same wordmark, near-black text on white background. |
| app-icon-1024.png | PNG | 1024 x 1024 | 512 px source upscaled with Lanczos resampling plus light sharpening, on a near-black (#050810) rounded square with transparent corners. |
| dovarek.ico | Windows ICO | 16, 24, 32, 48, 64, 128, 256 | App icon, same design as app-icon-1024.png. |
| dovarek-tray.ico | Windows ICO, transparent | 16, 20, 24, 32, 48 | Simplified flat mark (from the SVG) with brighter silver/red so the D and bars stay readable at 16 px. |
| dovarek.icns | macOS ICNS | 16, 32, 64, 128, 256, 512, 1024 (incl. Retina @2x entries) | Same design as app-icon-1024.png. |
| colors.txt | Text | - | Primary #D91A1A, Secondary #050810, Accent #C9D3DF. |
| preview.png | PNG | contact sheet | All assets on light and dark backgrounds. |

## Caveats
- The SVG logo and wordmark are simplified redraws, not the original artwork. The
  raster PNGs keep the original brushed-metal and glow look.
- app-icon-1024.png, the large ICO sizes and the 1024 ICNS entry are upscaled from
  the 512 px source, so they are slightly softer than a native 1024 px render.
- Tray icon: on a light taskbar the silver D is faint at 16 px; the red bars carry it.
