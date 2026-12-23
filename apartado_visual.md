# Apartado Visual — XenRust Xbox 360 Dashboard

Este documento detalla la renovación completa del apartado visual del launcher nativo de **XenRust**, rediseñado con una estética fiel al **Dashboard clásico / NXE de Xbox 360** combinada con la navegación lateral y tarjetas diagnósticas inspiradas en `deadinside28/bloodborne_pc` (`bbport`), la vista previa **3D interactiva del Avatar siguiendo la estructura original de *Kinect Sports*** (`XAVATAR_MODEL`), y las mejoras visuales dentro de *Kinect Sports*. Todo corre 100 % nativo en Rust (`eframe`/`egui` + `wgpu`).

---

## 1. Vista general del nuevo apartado visual

![Biblioteca y Dashboard Xbox 360 de XenRust](docs/visual/01_biblioteca_dashboard.png)

### ¿Qué cambió respecto al launcher anterior?
El launcher previo era una ventana fija de `860×572` con tres bloques estáticos (*Juegos*, *Cámara* y *DLC*) sin barra de navegación lateral, sin detección de hardware ni configuración de GPU/idioma/guardado/avatar.

El nuevo launcher incorpora:
- **Ventana redimensionable** (`1160×760`, mínimo `920×640`) con fondo **Xbox 360 NXE** pintado vectorialmente: degradado grafito-esmeralda, onda luminosa verde Xbox superior, anillos concéntricos estilo *Xbox Guide Orb*, tarjetas translúcidas con brillo especular superior y botones circulares estilo mando Xbox 360 (`A`, `X`, `Y`).
- **Dashboard lateral izquierdo fijo** con 8 secciones navegables e iconos vectoriales propios.
- **Panel inferior izquierdo de Configuración Rápida + botón `(A) Jugar`** siempre accesible desde cualquier sección.
- **Conexión real con el runtime**: cada ajuste envía flags reales (`--lang`, `--saves`, `--avatar`, `--camera-index`, `--width`, `--height`, `--fullscreen`, `--dlc`, `--trace`) y variables de entorno (`XENRUST_GPU`, `XENRUST_GPU_BACKEND`, `XENRUST_PRESENT_MODE`, `XENRUST_SCALING`, `XENRUST_POSE_BACKEND`, `XENRUST_FAKE_PLAYER`) al binario nativo.

---

## 2. Dashboard lateral izquierdo y Configuración rápida

En el lateral izquierdo se concentran la navegación y los controles esenciales:

1. **Cabecera de marca**: logo `XR` con halo verde Xbox y etiqueta `XBOX 360 DASHBOARD`.
2. **Navegación por pestañas (Blades)** con barra lateral verde iluminada e insignias dinámicas:
   - **Biblioteca** (conteo de títulos detectados).
   - **Contenido DLC** *(solo se habilita cuando el juego seleccionado soporta DLC; si no, queda desactivado con etiqueta `No comp.` / `N/A`)*.
   - **Avatar Xbox 360** *(muestra insignia `360` cuando el juego importa APIs `XamAvatar*`, como Kinect Sports)*.
   - **Cámara y Tracking** *(estado en vivo: `Kinect`, `Cam` u `Off`)*.
   - **Gráficos y Pantalla** *(muestra `dGPU`, `iGPU` o `SW` según la gráfica elegida)*.
   - **Controles** *(número de mandos XInput conectados en vivo o `Teclado`)*.
   - **Avanzado / Dev** *(muestra `ON` cuando hay flags de depuración activos)*.
   - **Registro (Log)** *(contador de eventos del sistema)*.
3. **Apartado inferior izquierdo de Configuración rápida**:
   - **Idioma de interfaz (`ES` / `EN`)** instantáneo.
   - **Idioma del juego**: desplegable filtrado **exclusivamente a los idiomas detectados dentro del ISO/XEX del juego activo**.
   - **Gráfica (GPU)** con **aviso contextual inmediato** justo debajo indicando posibles problemas (consumo, VRAM, FPS o compatibilidad de driver); al hacer clic abre el diagnóstico completo.
   - **Dispositivo de cámara / tracking**: selección directa entre `Kinect 360 (USB)`, webcams enumeradas en Windows o `Sin cámara`.
   - **Botón cápsula verde Xbox 360 `(A) Jugar`** (cambia automáticamente a `(X) Preparar` si el título todavía no tiene su `.exe` nativo compilado).

---

## 3. Gráficos, GPU y diagnóstico de problemas por tarjeta

![Gráficos, GPU y diagnóstico de problemas](docs/visual/02_graficos_gpu_advertencias.png)

### Qué se implementó (`crates/gpu/src/renderer.rs`, `crates/runner/src/launcher/`)
- **Enumeración real de adaptadores con `wgpu`**: detecta todas las GPUs físicas DX12 y Vulkan presentes en el equipo (en la captura real: `NVIDIA GeForce GTX 1650`, `Intel(R) UHD Graphics` y `Microsoft Basic Render Driver`) junto con sus capacidades (`FLOAT32_FILTERABLE` y `CLAMP_TO_BORDER`).
- **Selección de API gráfica**: `Auto (DX12 / Vulkan)`, `Direct3D 12 (Recomendado)` y `Vulkan`.
- **Panel dinámico de Diagnóstico e impacto**: al cambiar entre `dGPU`, `iGPU`, `CPU/SW` o entre `DX12` y `Vulkan`, se muestran en dos columnas las **Ventajas (`[+]`)** y los **Posibles problemas (`[!]`)**:
  - **GPU Dedicada (`dGPU`)**: 60 FPS óptimos y compilación rápida; advierte sobre mayor consumo/calor y posible competencia de VRAM en tarjetas de 4 GB si BlazePose DirectML corre en la misma dGPU.
  - **GPU Integrada (`iGPU`)**: bajo consumo; advierte sobre caídas por debajo de 60 FPS en escenas 3D (Kinect Sports), compilación de shaders más lenta, latencia ~37–45 ms en DirectML y posibles artefactos en texturas `k_16` o letras karaoke si faltan extensiones.
  - **Vulkan vs Direct3D 12**: advierte que cambiar de API puede requerir limpiar `pipelines/<TITLEID>.bin` y posibles diferencias de estabilidad en drivers integrados.
- **Opciones de pantalla**: resolución inicial (`1280×720`, `1920×1080`, `Pantalla completa`), modo de presentación (`Auto`, `Mailbox`, `VSync Fifo`, `Inmediato`) y filtro de escalado (`Lineal` o `Nítido / Nearest`).
- **Caché de shaders / pipelines**: muestra el tamaño real de `pipelines/<TITLEID>.bin` con botón para limpiarlo o abrir su carpeta.

---

## 4. Avatar de Xbox 360 — Estructura 3D original de *Kinect Sports*

![Sección Avatar de Xbox 360 con modelo 3D original de Kinect Sports](docs/visual/03_avatar_xbox360.png)

### Qué se implementó (`crates/runner/src/launcher/avatar_3d.rs`, `crates/kernel/src/avatar.rs`, `crates/kernel/src/xam.rs`)
- **Misma estructura de modelo 3D que *Kinect Sports***: el visor 3D del launcher carga en tiempo de ejecución el modelo original **`XAVATAR_MODEL`** de *Kinect Sports* (**2.252 vértices / 3.258 triángulos**, altura `1.50 m`, formato de vértice de 40 bytes con normales `11_11_10` y 4 pesos de hueso por vértice — sin incluir assets con copyright en el repositorio, con un modelo paramétrico 3D equivalente de `1.50 m` como respaldo si no hay volcado local).
- **Pose relajada de podio con Linear Blend Skinning (LBS)**: aplica skinning de 4 huesos reales sobre la jerarquía original (clavículas, hombros, codos, muñecas y manos) para bajar los brazos de la T-pose a la postura natural del Dashboard de Xbox 360, e iluminación de estudio de 3 puntos con luz de borde (*rim light*) y podio circular verde brillante.
- **Interacción 360°**: se puede arrastrar directamente sobre el avatar 3D para rotarlo libremente o usar los ángulos rápidos (`Frontal`, `3/4`, `Perfil`, `Espalda`).
- **Atlas facial y de vestimenta 256×256 compartido con el juego**: tanto la vista previa 3D del launcher como los personajes dentro de *Kinect Sports* usan el mismo atlas procedural `256×256` (`detail_uv_for_pos` + `render_detail_atlas_rgba`): ojos expresivos con esclerótica, iris, pupila, reflejos especulares y pestañas; cejas esculpidas; sombreado de nariz y mejillas; sonrisa; cabello suavizado con hebras y línea frontal anti-aliased (eliminando los polígonos dentados en la frente); cuello deportivo, franja en la camiseta y suela de zapatillas.
- **Subida y exportación de archivos de Avatar Xbox 360**: soporta `XAVATAR_METADATA` binario (`.xavatar`, `.bin`, `.avatar`), paquetes STFS de perfil Xbox 360 (`CON `/`LIVE`/`PIRS`) y perfiles `.xav`/`.json`, tanto con botón como arrastrando el archivo sobre la ventana.
- **Inyección real en el kernel**: `--avatar <archivo>` alimenta `XamAvatarGetManifestLocalUser` (`0x05DE`), `XamAvatarManifestGetBodyType` (`0x05F1`) y `XamAvatarGetAssets` (`0x05E1`), mientras los oponentes IA (`XamAvatarGetMetadataRandom` / `SignedOutProfile`) reciben apariencias variadas y únicas.

---

## 5. Cámara, Tracking Kinect y prueba rápida

![Cámara y Tracking Kinect](docs/visual/04_camara_kinect.png)

### Qué se implementó (`crates/kinect/src/{usb.rs,kinect360.rs,camera.rs}`)
- **Detección no bloqueante de Kinect 360 USB** (`045E:02AE` mediante `CM_Get_Device_Interface_ListW`, sin bloquear WinUSB): muestra en tiempo real `USB CONECTADO` o `NO DETECTADO`.
- **Enumeración real de webcams** vía `nokhwa::query` y selección por índice (`--camera-index N`).
- **Aceleración BlazePose ONNX** (`XENRUST_POSE_BACKEND`): selección directa entre `Auto / dGPU DirectML (~9–12 ms)`, `iGPU DirectML (~37–45 ms)`, `CPU 2 hilos (~21 ms)` y `CPU 4 hilos`.
- **Prueba rápida de cámara y esqueleto**: acceso directo a `kinect-view` para verificar encuadre y FPS antes de jugar.

---

## 6. Contenido descargable (DLC) condicional por título

![Contenido descargable DLC](docs/visual/05_dlc_contenido.png)

### Qué se implementó (`crates/runner/src/game_probe.rs`, `crates/runner/src/launcher/`)
- **Activación condicional**: la pestaña **Contenido DLC** solo se activa si el análisis del XEX/ISO confirma soporte DLC (`XamContentCreateEnumerator` `0x025C`, `XamContentAggregateCreateEnumerator` `0x025B`, `XamContentGetLicenseMask` `0x0262` o carpeta `DLC` / `AM_DLC` dentro del ISO).
- Si el juego seleccionado no soporta DLC, la pestaña queda deshabilitada y `--dlc` no se envía al ejecutable.
- Incluye selector de carpeta DLC, descompresión de `.zip` en segundo plano, filtro en vivo y listado de paquetes STFS del `Title ID` activo.

---

## 7. Controles, Anillo de Luz Xbox 360, Idiomas del ISO y las 7 mejoras

![Controles y Anillo de Luz Xbox 360](docs/visual/06_controles_anillo360.png)

1. **Detección automática de idiomas en el ISO/XEX** (`game_probe.rs` + `locale.rs`): lee tablas `XDBF/SPA`, carpetas `AMLoctext/*`, `cultures.txt`, `*_default_x360.cfg` y paquetes de voz `nuisp<LCID>` (en *Kinect Sports* detecta los **13 idiomas reales** del disco) y actualiza `XamGetLanguage`, `XamGetLocaleEx` y `ExGetXConfigSetting`.
2. **Carpeta de progreso y guardado en la Biblioteca**: selector de ruta (`--saves <dir>` conectado a `rt.vfs.set_save_root`), restauración por defecto, apertura en el Explorador y respaldos automáticos con fecha.
3. **Cabecera Hero por juego**: portada personalizada (`assets/covers/<TITLEID>.png`) o arte Xbox 360 procedural con `Title ID`, estado nativo, soporte DLC, soporte Avatar e idiomas detectados.
4. **Verificador de salud del entorno (System Check)**: comprueba modelos ONNX, FFmpeg XMA2, Kinect 360 USB, binario nativo y caché GPU.
5. **Gestión de caché de pipelines**: inspección de tamaño y limpieza en un clic desde Biblioteca o Gráficos.
6. **Controles y Atajos**: anillo de luz Xbox 360 en vivo (`XInputGetState`, `P1`–`P4`), mapeo visual de teclado y atajos de `Kinect Guide` (`F1`) y motor (`PageUp`/`PageDown`/`Home`).
7. **Avanzado / Desarrollador y Registro (Log)**: `--trace`, `--dump-shaders`, `--dump-frames`, `XENRUST_FAKE_PLAYER`, variables de entorno personalizadas, vista previa exacta del comando PowerShell y consola de registro integrada.

---

## 8. Correcciones gráficas y de modelos en *Kinect Sports*

Además del launcher, se corrigieron los 4 fallos visuales reportados dentro del juego:

| Problema en *Kinect Sports* | Causa raíz encontrada | Corrección aplicada |
| --- | --- | --- |
| **Anillo de carga de la mano se llenaba por mitades de golpe** | `xenos.rs` descartaba los bits de stencil en `RB_DEPTHCONTROL`, dejaba `stencil: Default::default()` y no llamaba a `set_stencil_reference`, anulando la máscara rotatoria Scaleform (`depth 00008701` → `00708771` → `00700271`). | Soporte completo de stencil Xenos (`PipelineKey.stencil_mask`, `stencil_state`, `stencil_op`, `set_stencil_reference`, caché `XRPL` v2 en `pipelines.rs`). |
| **Estela invisible de la pelota en tenis de mesa y de la bola en bolos** | Los emisores de partículas GPU (`vs_b143666d8e692ea0` y `vs_4033d2baed4643c5`) usan `MEMEXPORT` (`ALLOC kind=3`, `eA`/`eM0..eM4`), que `translate.rs` descartaba en `oscratch`, dejando en ceros el buffer de vértices `13891000`. | Implementación completa de `MEMEXPORT` en `translate.rs` + despacho `@compute` y escritura `xe_gpu_memexport_stream_t` con máscaras parciales en `xenos.rs`, índices inmediatos en `pm4.rs` y límite por defecto en `PA_SU_POINT_MINMAX`. |
| **Malla de tenis de mesa irregular / con huecos** | `sampler()` usaba `anisotropy_clamp: 1`, `half_rgba8` mezclaba hilos blancos con negro transparente y `alpha_pass` usaba umbral `0.625` para `0xAA` (`D3DALPHATOMASK_DITHER_DISABLE`). | Filtrado anisotrópico en `sampler()`, mipmaps con peso alfa en `texture.rs` y umbral exacto `offset / 4.0` (`0.50` para `0xAA`) en `translate.rs`. |
| **Personajes bruscos y sin detalle facial** | El cuerpo base se dividía en triángulos gruesos para el cabello (generando dientes en la frente) y carecía de rostro o detalles en el slot `t2`. | Remapeo de `uv2` continuo sin espejo + atlas DXT5 `256×256` en `t2` con ojos, cejas, nariz, boca, cabello suavizado y detalles deportivos, más variedad automática para oponentes IA en `avatar.rs` y `xam.rs`. |

---

## 9. Resumen de archivos creados y modificados

| Archivo | Cambio principal |
| --- | --- |
| `crates/gpu/src/{xenos.rs,pipelines.rs,translate.rs,texture.rs,pm4.rs,renderer.rs,lib.rs}` | Stencil Xenos real, `MEMEXPORT` por compute + escritura en RAM invitada, índices inmediatos, anisotropía, mipmaps con peso alfa, umbral `alpha_pass`, enumeración/selección real de GPU y opciones de presentación. |
| `crates/kernel/src/{avatar.rs,locale.rs,runtime.rs,xam.rs,xboxkrnl.rs,lib.rs}` | Atlas facial/cabello/ropa `256×256` DXT5 (`t2`) + `uv2`, carga/exportación de `AvatarProfile`, oponentes IA variados e idioma de sistema `XboxLanguage`. |
| `crates/kinect/src/{usb.rs,kinect360.rs,camera.rs}` | Detección no bloqueante de Kinect 360 USB y enumeración de webcams. |
| `crates/input/src/lib.rs` | Detección en vivo de mandos Xbox conectados (`connected_controllers`). |
| `crates/runner/src/game_probe.rs` | Inspector de ISO/XEX para idiomas soportados, soporte DLC y APIs `XamAvatar`. |
| `crates/runner/src/launcher/{mod.rs,avatar_3d.rs,theme.rs,i18n.rs,settings.rs,sections.rs}` | Nuevo Dashboard Xbox 360 modular, visor 3D interactivo basado en la estructura `XAVATAR_MODEL` de *Kinect Sports* y captura offscreen silenciosa (`--render-screenshot`). |
| `crates/runner/src/main.rs` | Flags CLI `--section`, `--render-screenshot`, `--saves`, `--lang`, `--avatar`, `--camera-index`, `--width`, `--height`, `--fullscreen`. |
