# Kinect para Xbox 360 por WinUSB (sin el SDK 1.8)

XenRust habla con el Kinect para Xbox 360 directamente por USB, con WinUSB: el driver USB
genérico de Microsoft. No usa `kinectcamera.sys` del Kinect SDK 1.8, que Windows 11 bloquea con
la Integridad de memoria (HVCI) activada: la cámara queda en "Error" (código 39) y el Visor de
eventos muestra CodeIntegrity 3111 "no es compatible con la aplicación de hipervisor". El protocolo
de la cámara y del motor es el de OpenKinect/libfreenect, reescrito en Rust en
`crates/kinect/src/kinect360.rs`; todo el acceso a Windows está en `crates/kinect/src/usb.rs`.

La webcam sigue siendo la opción por defecto. El Kinect es opcional.

## Qué hace falta

- El Kinect con su adaptador de corriente enchufado (el USB solo no alcanza para la cámara).
- Cada dispositivo del Kinect con el driver WinUSB:

| Dispositivo | VID:PID | Estado con el SDK 1.8 instalado |
|---|---|---|
| Motor ("Kinect for Windows Device" / "Xbox NUI Motor") | 045E:02B0 | ya usa WinUSB: funciona |
| Cámara ("Kinect for Windows Camera" / "Xbox NUI Camera") | 045E:02AE | `KinectCamera`, bloqueado: hay que cambiarlo |
| Audio (compuesto, interfaces 0/1 WinUSB, 2 `usbaudio`) | 045E:02BB | no se toca |

## Pasar la cámara a WinUSB (una vez)

1. Descargar Zadig desde su sitio oficial (https://zadig.akeo.ie).
2. Abrir Zadig. Menú Options > List All Devices.
3. Elegir "Kinect for Windows Camera" (o "Xbox NUI Camera"). Comprobar que el USB ID dice
   `045E 02AE`.
4. A la derecha elegir **WinUSB** y pulsar Replace Driver.
5. Desenchufar y volver a enchufar el USB del Kinect.

En el Administrador de dispositivos la cámara debe quedar sin error y con servicio `WinUSB`. Se
puede comprobar en PowerShell:

```powershell
Get-PnpDevice -PresentOnly | Where-Object InstanceId -match 'VID_045E&PID_02(AE|B0)' | Select-Object Status, FriendlyName, Service
```

No hace falta desactivar la Integridad de memoria.

## Volver atrás

Administrador de dispositivos > la cámara > Desinstalar el dispositivo, marcando "Intentar quitar
el controlador". Al volver a enchufar, Windows vuelve a instalar el driver del SDK (que seguirá
bloqueado mientras la Integridad de memoria esté activada).

## Usarlo

Ver la cámara, la profundidad y mover el motor:

```powershell
cargo run --release -p xenrust-kinect --bin kinect-view -- --kinect
```

- D: alterna color y profundidad (cerca blanco, lejos oscuro, el jugador en verde).
- Flecha arriba / abajo: inclina el sensor de a 2 grados (rango ±31).
- L: cambia el color del LED.
- El título muestra esqueletos por segundo, retraso, distancia de la cadera, ángulo del motor y el
  acelerómetro.

Jugar con el Kinect:

```powershell
.\generated\jd2015_native.exe run --window --kinect
```

Si el Kinect no abre, el juego avisa por qué y sigue con la webcam. Solo un programa puede usar
el Kinect a la vez: cierra `kinect-view` antes de abrir el juego.

Párate a 1.8-3 m del sensor con el cuerpo entero a la vista.

- Automático: en el menú de pausa, **Kinect Guide** (o el **Kinect Tuner**) pone el LED amarillo,
  te espera hasta 15 s e inclina el sensor hasta centrarte; vuelve a verde al terminar. El
  resultado sale en la consola como `[kinect] Kinect tuner: ...`. Sin nadie delante, lo nivela.
- Manual, con la ventana del juego al frente: **RePág** sube 2 grados, **AvPág** baja 2 grados,
  **Inicio** lo nivela. Cada cambio sale en la consola como `[kinect] tilt N degrees`.

Con el sensor inclinado, el juego recibe la gravedad que mide su acelerómetro, así que tu cuerpo
no le parece inclinado y el piso no se mete en tu silueta.

Pruebas con el hardware conectado:

```powershell
cargo test -p xenrust-kinect -- --ignored motor_live --nocapture
```

```powershell
cargo test -p xenrust-kinect -- --ignored kinect360_live --nocapture
```

## Qué mejora frente a la webcam

- La distancia de cada articulación se mide con la cámara de profundidad en vez de estimarse por
  el tamaño del cuerpo: sin bombeo de profundidad al quedarse quieto.
- La silueta que ve el juego (recuadro Kinect, "Step in!") es la del jugador real, recortada de
  la imagen de profundidad, no cápsulas dibujadas.
- Las articulaciones siguen saliendo de MediaPipe sobre la imagen de color del Kinect: el
  reconocimiento de la persona es el mismo que con la webcam.

## Límites

- Calibración media del Kinect 360 (Nicolas Burrus): unos milímetros de error por unidad.
- Un solo jugador.
- Modelo 1473: si su motor solo responde por el dispositivo de audio, ese camino necesita el
  firmware de audio cargado; con el SDK instalado el motor 02B0 respondió directo.
