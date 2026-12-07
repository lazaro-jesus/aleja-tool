> **Nota (2026-11-21): este documento describe el módulo ADB por USB
> eliminado (nusb + RSA propios: `adb.rs`, `fastboot.rs`,
> `bulk_channel.rs`, `adb_auth.rs`). El ADB actual es solo por CLI:
> `adb.exe`/`fastboot.exe` embebidos de platform-tools (ver `src/adb/`).
> No lo uses como referencia del código actual.**
>
> Movido de la raíz a `docs/` el 2026-12-07 (revisión profunda); el
> contenido no cambia, solo la ubicación.

# Módulo ADB — explicación detallada

> Archivo: `adb.rs` (Rust, nusb 0.2.9, rsa 0.10.0, solo Windows como objetivo).
> Código en inglés, comentarios en español. Fastboot está separado en
> `fastboot.rs`, el transporte bulk compartido en `bulk_channel.rs` y
> la clave RSA del host en `adb_auth.rs`.
> El archivo combinado anterior, `adb_fastboot.rs`, fue eliminado.

## 1. Qué es y qué hace

El módulo ADB es la parte de la herramienta que habla con un teléfono
Android cuando está en modo depuración USB (ADB). No es un cliente ADB
completo: es la capa de **detección, vigilancia y handshake**.

Hace cuatro cosas:

1. **Detectar** qué dispositivos USB conectados son ADB.
2. **Vigilar** conexiones y desconexiones ADB en vivo.
3. **Probar** la conexión con el handshake CNXN, para saber si el
   teléfono acepta al host o si está pendiente de autorizar.
4. **Autenticar** el host con RSA: firma el token AUTH, envía la
   clave pública cuando el teléfono no la conoce, espera a que el
   usuario pulse *Allow* y reintenta el handshake si sigue sin
   autorizar (§7.5).
5. **Ejecutar comandos** por shell: abre un stream al servicio
   `shell:` y devuelve su salida, o abre cualquier servicio con
   `open_service()` y habla por el stream (§7.6).

## 2. Qué NO hace

- **No implementa el protocolo sync:.** No hay `push`/`pull` ni
  `ls` de archivos. Se abre con `open_service("sync:")` y se habla
  su protocolo binario encima, pero eso es otro módulo.
- **No implementa shell v2.** `shell()` usa shell v1: mezcla
  stdout y stderr y no devuelve el exit code. Para el exit code,
  añade `; echo EXIT:$?` al comando.
- **No desbloquea por sí solo.** Solo establece y verifica el canal
  con el teléfono. El desbloqueo es lógica de la herramienta, encima
  de este módulo.

## 3. Archivos tras la separación

| Archivo | Responsabilidad |
|---|---|
| `usb_monitor.rs` | Detección general USB, listado VID/PID, detección de modo (`DeviceMode`), watcher general. |
| `bulk_channel.rs` | Transporte bulk compartido: abrir interfaz, reclamarla, descubrir endpoints, leer y escribir. No sabe de protocolos. |
| `adb.rs` | Solo ADB: detección, watcher filtrado, handshake CNXN, autenticación RSA con reintento y servicios (streams y shell). |
| `adb_auth.rs` | Clave RSA del host: carga/genera `adbkey`, firma el token AUTH y codifica la clave pública en formato Android. |
| `fastboot.rs` | Solo Fastboot: detección, watcher filtrado, comandos ASCII y `getvar`. |
| `main_example.rs` | Ejemplo: lista todo al arrancar y vigila ADB y Fastboot por separado. |

`adb.rs` no importa nada de `fastboot.rs` y viceversa. Lo único que
comparten es `bulk_channel.rs` y `usb_monitor.rs`, porque los dos
protocolos usan el mismo transporte físico: una interfaz USB con dos
endpoints bulk.

## 4. Cómo se detecta un dispositivo ADB

La detección vive en `usb_monitor.rs` (`detect_mode()`), no en
`adb.rs`. `adb.rs` solo filtra por el resultado: `device.mode ==
DeviceMode::Adb` (o `device.is_adb()`).

Un dispositivo se clasifica como ADB por dos vías, en este orden:

1. **Interfaz USB:** clase `0xFF` (vendor-specific), subclase `0x42`,
   protocolo `0x01`. Esa es la firma de la interfaz ADB. Fastboot usa
   el mismo par clase/subclase, pero protocolo `0x03`; por eso el
   protocolo es lo que los distingue.
2. **VID/PID conocido:** algunos equipos no exponen las interfaces en
   Windows (ver §8), así que la tabla de VID/PID conocidos actúa como
   respaldo.

En la práctica, `adb.rs` ofrece:

```rust
pub fn find_adb_devices() -> Vec<UsbDevice>
```

que devuelve los ADB conectados ahora mismo, ordenados por VID/PID
(ese orden lo pone `list_devices()` en `usb_monitor.rs`).

## 5. El watcher ADB: `spawn_adb_watcher()`

```rust
pub fn spawn_adb_watcher(tx: Sender<AdbEvent>) -> JoinHandle<()>

pub enum AdbEvent {
    Connected(UsbDevice),
    Disconnected(DeviceId),
}
```

Flujo interno, paso a paso:

1. Lanza un hilo propio.
2. Dentro, abre el watcher general con `spawn_usb_watcher()` de
   `usb_monitor.rs`, que a su vez usa `nusb::watch_devices()`. Ese
   watcher ya emite `Connected` para lo enchufado al arrancar y luego
   los eventos en vivo, con un debounce de 200 ms en Windows para
   dejar que el sistema termine de enumerar el dispositivo compuesto.
3. Filtra: solo reenvía los eventos cuyo modo es ADB. Los demás
   dispositivos (MTP, ratón, EDL, etc.) se ignoran aquí.
4. Para las desconexiones, `watch_devices()` solo entrega el `DeviceId`,
   no el modo. Por eso el watcher guarda un `HashMap<DeviceId, ()>`
   con los ids ADB vistos: al llegar un `Disconnected`, mira si ese id
   estaba en el mapa y solo entonces reenvía `AdbEvent::Disconnected`.

El canal es `std::sync::mpsc`: el hilo emisor vive mientras el
receptor exista; si el receptor se suelta, el envío falla y el hilo
termina (`break`).

## 6. El canal bulk: `bulk_channel.rs`

ADB no habla por el endpoint de control (EP0), salvo para enumerar.
Habla por **bulk**: dos endpoints de la interfaz ADB, uno OUT
(host → teléfono) y uno IN (teléfono → host). `BulkChannel` es esa
abstracción.

### 6.1 `BulkChannel::open(info, DeviceMode::Adb)`

1. **Abre el dispositivo** con `open_with_retry()` (5 intentos cada
   200 ms). El reintento existe porque en Windows, al conectar un
   dispositivo compuesto, las interfaces pueden no estar listas cuando
   llega el evento `Connected`.
2. **Busca la interfaz ADB en la configuración activa**
   (`device.active_configuration()`): recorre
   `config.interfaces()`, toma el primer *alt setting* de cada una y
   compara clase `0xFF`, subclase `0x42`, protocolo `0x01`. De sus
   endpoints guarda los bulk IN y OUT (por `transfer_type()` y
   `direction()`).
3. **Respaldo por resumen:** si la configuración no dio la interfaz,
   usa `UsbDevice::from_info(info)`, que ya trae el resumen de
   interfaces sin abrir el dispositivo.
4. **Reclama la interfaz** con `device.claim_interface(número)`. En
   Windows esto exige el driver WinUSB (ver §8). Si otro cliente
   (`adb.exe`) la tiene, falla con *Busy*.
5. **Respaldo de endpoints:** si aún faltan, los lee del descriptor
   de la interfaz ya reclamada (`interface.descriptor()`).
6. **Último recurso:** prueba los pares habituales `0x01 OUT /
   0x81 IN` y `0x02 OUT / 0x82 IN`, abriendo cada endpoint y quedándose
   con el primer par que existe en el descriptor.
7. Abre los endpoints definitivos con
   `interface.endpoint::<Bulk, Out>(dirección)` e
   `interface.endpoint::<Bulk, In>(dirección)`, y guarda
   `max_packet_size` (mínimo 64).

### 6.2 Leer y escribir

```rust
pub fn write(&mut self, data: &[u8]) -> Result<(), ChannelError>
pub fn read_packet(&mut self) -> Result<Vec<u8>, ChannelError>
pub fn read_exact(&mut self, needed: usize) -> Result<Vec<u8>, ChannelError>
```

- `write()` hace una transferencia bulk OUT con
  `transfer_blocking(datos, timeout)` y un timeout de 5 segundos
  (`DEFAULT_TIMEOUT`).
- `read_packet()` hace una transferencia bulk IN de un paquete
  (`max_packet_size` bytes como máximo). Así se leen las respuestas
  que son un solo paquete.
- `read_exact(n)` lee exactamente `n` bytes juntando varios paquetes.
  Es lo que necesita ADB, porque un mensaje puede llegar fragmentado
  en varios paquetes USB. Los bytes sobrantes de una transferencia
  quedan en el campo `pending` para la próxima lectura; sin ese
  búfer, el siguiente mensaje se leería corrupto.

### 6.3 Errores: `ChannelError`

```rust
pub enum ChannelError {
    Usb(String),             // error de nusb al abrir / reclamar
    Transfer(TransferError), // error de transferencia bulk (guarda el
                             // TransferError original; is_timeout() dice
                             // si fue un timeout, que llega como Cancelled)
    NotFound(String),        // no hay interfaz o endpoints bulk
    WrongMode(String),       // el dispositivo no está en modo ADB
    Protocol(String),        // el protocolo respondió algo inválido
    Auth(String),            // fallo de autorización (sin Allow, sin clave...)
}
```

Es el tipo de error que devuelven tanto `adb.rs` como `fastboot.rs`,
porque los fallos de transporte son los mismos en los dos. Los
mensajes van en inglés y conservan el texto del error original de
nusb.

## 7. El protocolo ADB

Fuente: `protocol.txt` de AOSP (Android Open Source Project).

### 7.1 Formato del mensaje

Todo mensaje ADB es:

```
cabecera de 24 bytes + payload (opcional)
```

La cabecera son 6 palabras de 32 bits en *little-endian*:

| Offset | Campo | Significado |
|---|---|---|
| 0 | `command` | Identificador del comando, en ASCII (`CNXN`, `AUTH`, `OPEN`, `OKAY`, `WRTE`, `CLSE`) |
| 4 | `arg0` | Primer argumento, depende del comando |
| 8 | `arg1` | Segundo argumento, depende del comando |
| 12 | `data_length` | Longitud del payload que sigue |
| 16 | `data_check` | Suma de los bytes del payload |
| 20 | `magic` | `command ^ 0xffffffff`, para validar la cabecera |

En el código, esto es `AdbMessage`:

```rust
struct AdbMessage {
    command: u32,
    arg0: u32,
    arg1: u32,
    data: Vec<u8>,
}
```

y `encode()` construye la cabecera en ese orden, con
`to_le_bytes()` en cada campo. `checksum()` es la suma de los bytes
del payload con acarreo (`wrapping_add`): pese a que el documento de
AOSP lo llama `data_crc32`, el valor real es una suma, no un CRC32.

Los comandos que importan aquí:

| Comando | Valor | Uso |
|---|---|---|
| `CNXN` | `0x4e584e43` | Iniciar la conexión |
| `AUTH` | `0x48545541` | El teléfono pide autenticación |

Los demás (`OPEN`, `OKAY`, `WRTE`, `CLSE`, `SYNC`) pertenecen a los
servicios, que este módulo no implementa.

### 7.2 El handshake: `AdbConnection::connect()`

```rust
pub struct AdbConnection {
    pub device: UsbDevice,
    pub version: u32,
    pub max_data: u32,
    pub identity: String,
    pub state: AdbState,
    channel: BulkChannel,
}

pub enum AdbState {
    Connected,
    Unauthorized,
}
```

Pasos exactos:

1. **Comprueba el modo.** Si `device.mode` no es ADB, devuelve
   `WrongMode`. No intenta hablar ADB con un teléfono en MTP o
   Fastboot.
2. **Abre el canal bulk** con `BulkChannel::open(info, DeviceMode::Adb)`
   (§6.1).
3. **Envía CNXN.** Construye un `AdbMessage` con:
   - `command = 0x4e584e43` (`CNXN`)
   - `arg0 = 0x01000000` (`ADB_PROTOCOL_VERSION`, la versión del
     protocolo anunciada)
   - `arg1 = 256 * 1024` (`ADB_MAX_DATA`, el tamaño máximo de payload
     que el host dice aceptar)
   - `data = b"host::"` (la *system identity string* mínima del host)
   
   y lo envía con `channel.write(&mensaje.encode())`.
4. **Lee la respuesta** con `read_message()`:
   - Lee exactamente 24 bytes con `read_exact(24)` y los interpreta
     como cabecera.
   - Valida `magic == command ^ 0xffffffff`. Si no coincide, es un
     `Protocol("invalid ADB message magic")`.
   - Lee `data_length` bytes de payload con `read_exact(data_length)`.
     Si supera 1 MiB, rechaza el mensaje (`Protocol("ADB payload too
     large")`) para no reservar memoria sin control.
5. **Interpreta el comando de respuesta:**
   - **`CNXN` → `AdbState::Connected`.** Guarda `version` (arg0 del
     teléfono), `max_data` (arg1) e `identity` (el payload como texto,
     por ejemplo `device::ro.product.model=...;ro.product.name=...;
     features=...`). Esa cadena identifica el teléfono y sus
     capacidades.
   - **`AUTH` → `AdbState::Unauthorized`.** El teléfono no reconoce
     al host y pide autenticación (arg0 = 1, TOKEN). `connect()`
     devuelve `Ok` igualmente, con `identity` vacío: que el teléfono
     pida autorización no es un error de transporte, es un estado que
     el usuario debe resolver pulsando *Allow* en el teléfono y
     volviendo a conectar.
   - **Cualquier otro comando → `Err(Protocol("unexpected ADB reply
     command ..."))`.**

El campo `channel` se guarda dentro de `AdbConnection` aunque ningún
método lo vuelva a leer todavía: al soltarlo se liberarían los
endpoints y la interfaz reclamada. Es lo que mantiene la conexión
viva mientras la estructura existe. Por eso lleva
`#[allow(dead_code)]` con ese comentario.

### 7.3 Entradas cómodas

```rust
impl AdbConnection {
    pub fn connect(info: &DeviceInfo) -> Result<Self, ChannelError>
    pub fn connect_first() -> Result<Self, ChannelError>
    pub fn connect_by_id(id: DeviceId) -> Result<Self, ChannelError>
    pub fn display(&self) -> String
}
```

- `connect_first()` conecta con el primer ADB de la lista actual.
- `connect_by_id()` conecta con el ADB de un evento del watcher, por
  su `DeviceId`. Es la que usa el ejemplo al recibir
  `AdbEvent::Connected`: busca el `DeviceInfo` con
  `find_device_info(id)` en `usb_monitor.rs` y luego llama a
  `connect()`.
- `display()` devuelve una línea lista para imprimir. En `Connected`
  incluye versión, `max_data` e identidad; en `Unauthorized` dice
  que hay que autorizar la depuración USB en el teléfono y reconectar.

### 7.4 Probar un equipo del evento

```rust
pub fn probe_adb_device(device: &UsbDevice) -> Result<String, ChannelError>
pub fn probe_adb_device_with_auth(
    device: &UsbDevice,
    key: &AdbKey,
    options: AdbAuthOptions,
) -> Result<String, ChannelError>
```

`probe_adb_device()` es el atajo sin autenticar: comprueba que el
modo es ADB, conecta por id y devuelve `display()`. Si algo falla
(sin WinUSB, ocupado por `adb.exe`, sin autorización, timeout),
devuelve el error y el ejemplo imprime `probe failed: ...` sin caerse.

`probe_adb_device_with_auth()` es la misma idea, pero autenticando
con RSA y reintentando (§7.5). Es la que usa el ejemplo cuando hay
clave disponible.

### 7.5 Autenticación RSA y reintento

Cuando el teléfono no conoce la clave del host, el handshake no
termina en CNXN: termina en AUTH. `AdbConnection::connect()` (sin
autenticar) se queda ahí, con estado `Unauthorized`.
`connect_with_auth()` completa el ciclo:

```
host                     teléfono
  | -- CNXN --------------> |
  | <-- AUTH TOKEN (20 B) -- |
  | -- AUTH SIGNATURE -----> |  (firma RSA del token, PKCS#1 v1.5 + SHA-1)
  | <-- AUTH RSAPUBLICKEY -- |  (la clave es nueva para el teléfono)
  | -- AUTH RSAPUBLICKEY -> |  (clave pública en formato Android)
  |                          |  (el teléfono muestra "Allow USB debugging")
  | <-- CNXN --------------- |  (el usuario pulsó Allow)
```

**La clave (`adb_auth.rs`, `AdbKey`).** Es la misma idea que el
`adbkey` de adb: una RSA de 2048 bits, guardada en
`%USERPROFILE%\.android\adbkey` (PEM PKCS#8, sin cifrar) con su
`.pub` al lado. `load_or_generate()` la carga si existe y, si no,
genera una nueva y la guarda (generarla tarda unos segundos, es
normal). La clave privada se guarda sin cifrar, como hace adb:
quien la tenga puede autorizarse en tus teléfonos, protégela como
tu `adbkey`.

**La firma.** El token de 20 bytes se firma con RSASSA-PKCS1-v1_5
y SHA-1 (`rsa::pkcs1v15::SigningKey::<Sha1>`, crate `rsa` 0.10.0
con features `pkcs1v15` y `sha1`). SHA-1 está roto como hash
general, pero el protocolo ADB exige exactamente esa firma; no hay
otra opción para hablar con adbd. Se usa solo para eso.

**La clave pública.** Android no usa PEM ni DER para esto: usa su
struct propia de 524 bytes, little-endian, en base64, seguida de
`" usuario@equipo"` (`libcrypto_utils/android_pubkey.cpp`):

| Campo | Tamaño | Valor |
|---|---|---|
| `modulus_size_words` | 4 | 64 |
| `n0inv` | 4 | `-1 / n[0] mod 2^32` (parámetro Montgomery, por iteración de Newton en u32) |
| `modulus` | 256 | módulo RSA, little-endian |
| `rr` | 256 | `(2^2048)^2 mod n`, little-endian |
| `exponent` | 4 | exponente público (65537) |

**La espera.** Después de enviar la clave pública, el teléfono no
responde nada hasta que el usuario pulsa *Allow* (o *Deny*).
`read_message_until()` sigue leyendo hasta el `auth_timeout` (30 s
por defecto): cada transferencia bulk espera 5 s, y un timeout solo
significa "sigue esperando". Si llega CNXN, la conexión queda en
`Connected`.

**El reintento.** Si se agota el `auth_timeout` sin CNXN, ese
intento termina con `ChannelError::Auth` y `connect_with_auth()`
vuelve a empezar el handshake completo (nuevo CNXN, nuevo TOKEN,
nueva firma) hasta `attempts` veces (3 por defecto, con 2 s entre
intentos). Solo los fallos de autorización reintentan: un error de
USB, de modo o de protocolo devuelve `Err` de inmediato, sin
reintentar. Si el usuario pulsa *Deny*, el teléfono suele cerrar la
conexión y la lectura falla con desconexión, que es un error fatal:
hay que volver a conectar. Si tras los 3 intentos nadie pulsó
*Allow*, devuelve `Err(Auth("device unauthorized after 3 attempts..."))`.

Opciones:

```rust
pub struct AdbAuthOptions {
    pub attempts: usize,        // 3 por defecto
    pub auth_timeout: Duration, // 30 s por defecto
    pub retry_delay: Duration,  // 2 s por defecto
}
```

### 7.6 Servicios ADB: streams y shell

Una vez el handshake queda en `Connected`, la conexión sirve para
abrir **streams** a servicios del teléfono. Cada stream es un canal
lógico sobre el mismo bulk: varios servicios podrían compartir una
conexión, pero este módulo usa uno a la vez (ver abajo).

**Los ids.** Cada stream tiene dos ids: el `local_id` del host y el
`remote_id` del teléfono. Los ids son relativos al remitente: en un
mensaje recibido, `arg0` es el id del otro extremo y `arg1` el
nuestro. Por eso `AdbStream` guarda los dos y los usa al revés según
la dirección.

**Abrir un servicio: `open_service()`.**

```rust
pub fn open_service(&mut self, service: &str) -> Result<AdbStream<'_>, ChannelError>
```

1. Comprueba que el estado es `Connected`. Si no, devuelve
   `Auth("not connected...")`: sin handshake no hay servicios.
2. Asigna un `local_id` nuevo (1, 2, 3...; nunca 0, como exige el
   protocolo) y lo guarda en `next_local_id`.
3. Envía `OPEN(local_id, 0, "servicio\0")`. El nombre del servicio
   va con **NUL final**: `"shell:getprop ro.product.model\0"`,
   `"sync:\0"`, `"exec:cmd\0"`. Sin ese NUL, adbd no reconoce el
   servicio.
4. Lee la respuesta: `OKAY` con `arg1 == local_id` significa que el
   teléfono aceptó y `arg0` es su `remote_id`; `CLSE` con
   `arg1 == local_id` significa que el servicio fue rechazado
   (también llega `CLSE` con `arg0 = 0` cuando falla el OPEN).
   Otros mensajes se ignoran, hasta 10, para no quedarse colgado
   si llega algo de otro stream.

**El stream: `AdbStream`.**

```rust
pub struct AdbStream<'a> {
    channel: &'a mut BulkChannel,
    local_id: u32,
    remote_id: u32,
    remote_max_data: u32,
    closed: bool,
}
```

Presta el canal bulk de la conexión (`&'a mut BulkChannel`), así
que mientras un stream vive no se puede abrir otro: el compilador
lo impide. Métodos:

- `write(&mut self, data)` — envía los datos en `WRTE`, en trozos
  de como máximo el `maxdata` que anunció el teléfono en el CNXN
  (si anunció 0, 4096). Cada WRTE lleva `arg0 = local_id`,
  `arg1 = remote_id`.
- `read(&mut self)` — lee un WRTE: `Ok(Some(datos))` con el
  payload, `Ok(None)` cuando el teléfono cierra el stream (CLSE).
  Espera como máximo 5 s por transferencia.
- `read_until(deadline)` / `read_all_until(deadline)` — como los
  anteriores, pero esperando hasta una fecha límite (para comandos
  lentos que tardan en soltar salida).
- `read_all()` — lee hasta el CLSE y concatena todo.
- `close()` — envía CLSE. Llamarlo dos veces no hace nada. El
  `Drop` del stream también envía CLSE si aún no se cerró, así que
  no se puede dejar un stream abierto por accidente.

**Control de flujo.** Cada WRTE recibido se confirma con un `OKAY`
(`arg0 = local_id`, `arg1 = remote_id`). Sin ese acuse, el teléfono
deja de enviar datos: es el control de flujo del protocolo. Por
eso `dispatch()` lo envía antes de devolver los datos. Y al recibir
un CLSE, se responde con otro CLSE antes de marcar el stream como
cerrado.

**Ejecutar un comando: `shell()`.**

```rust
pub fn shell(&mut self, command: &str) -> Result<String, ChannelError>
pub fn shell_with_timeout(&mut self, command: &str, timeout: Duration) -> Result<String, ChannelError>
pub fn exec_out(&mut self, command: &str) -> Result<Vec<u8>, ChannelError>
```

- `shell("getprop ro.product.model")` abre `shell:getprop
  ro.product.model`, lee toda la salida hasta el CLSE y la devuelve
  como texto. Es shell v1: stdout y stderr vienen mezclados y no
  hay exit code. Espera hasta 30 s por defecto
  (`DEFAULT_SHELL_TIMEOUT`); `shell_with_timeout()` deja elegir.
- `exec_out("screencap -p")` abre `exec:`, el mismo comando sin
  pty: la salida no se altera (sin saltos de línea añadidos ni
  control de terminal) y se devuelve en bytes, sin convertir a
  texto. Es lo que se usa para salida binaria.
- Para el exit code de un comando, añade `; echo EXIT:$?` al final
  y lee la última línea (o usa shell v2, que es un paso futuro).

**Un stream a la vez.** `open_service()` presta el canal de la
conexión, así que no se pueden tener dos streams vivos a la vez.
Para multiplexar habría que leer los mensajes en un hilo y
repartirlos por `local_id` a cada stream: es el diseño del servidor
ADB real, pero queda fuera de este módulo. En la práctica, para una
herramienta que ejecuta un comando, espera su salida y cierra, un
stream a la vez basta.

## 8. Notas de Windows y limitaciones

- **Driver WinUSB.** Para reclamar la interfaz ADB, Windows debe
  exponer el dispositivo con WinUSB. Con el driver MTP o el de
  Samsung en modo normal, `claim_interface` falla. En la práctica
  esto se resuelve instalando el driver USB de Google o asignando
  WinUSB al dispositivo (por ejemplo con Zadig), según el equipo.
- **Un solo cliente.** Si `adb.exe` (o el servidor ADB) ya tiene el
  equipo abierto, `claim_interface` falla con *Busy*. Antes de
  probar, hay que cerrar el otro cliente, por ejemplo con
  `adb kill-server`.
- **`interfaces()` y `manufacturer_string()`.** En Windows,
  `DeviceInfo::interfaces()` solo viene lleno en dispositivos
  compuestos ligados a `usbccgp`; si el equipo está ligado a un
  driver específico, viene vacío y la detección cae al VID/PID.
  Además, `manufacturer_string()` siempre devuelve `None` en
  Windows, porque Windows no guarda esa cadena en caché. Por eso el
  nombre visible sale de `product_string()`.
- **Sin compilar aquí.** El código se contrastó con el código fuente
  de nusb 0.2.9 y rsa 0.10.0 (docs.rs), pero no se compiló en esta
  máquina porque no tiene `cargo` ni `rustc`. Hay que compilarlo en
  Windows con `cargo build` antes de usarlo. Ojo: rsa 0.10.0 exige
  Rust 1.87 o superior.
- **Timeouts.** Cada transferencia bulk espera 5 segundos como
  máximo (`DEFAULT_TIMEOUT`). Si el teléfono no responde, la
  operación devuelve error en vez de quedarse colgada.

## 9. Ejemplo de uso

En `main_example.rs` (módulos `adb`, `adb_auth`, `bulk_channel`,
`fastboot`, `usb_monitor`):

```rust
let key = match AdbKey::default_path() {
    Some(path) => AdbKey::load_or_generate(&path).ok(),
    None => None,
};

let (adb_tx, adb_rx) = std::sync::mpsc::channel();
let _adb_handle = spawn_adb_watcher(adb_tx);

loop {
    while let Ok(event) = adb_rx.try_recv() {
        match event {
            AdbEvent::Connected(device) => {
                println!("[+] ADB CONNECTED {}", device.display_detailed());
                match &key {
                    Some(key) => {
                        match AdbConnection::connect_with_auth_by_id(
                            device.id,
                            key,
                            AdbAuthOptions::default(),
                        ) {
                            Ok(mut connection) => {
                                println!("    {}", connection.display());
                                match connection.shell("getprop ro.product.model") {
                                    Ok(output) => {
                                        println!("    model: {}", output.trim());
                                    }
                                    Err(error) => {
                                        println!("    shell failed: {error}");
                                    }
                                }
                            }
                            Err(error) => println!("    probe failed: {error}"),
                        }
                    }
                    None => match probe_adb_device(&device) {
                        Ok(report) => println!("    {}", report),
                        Err(error) => println!("    probe failed: {error}"),
                    },
                }
            }
            AdbEvent::Disconnected(id) => {
                println!("[-] ADB DISCONNECTED {:?}", id);
            }
        }
    }
    thread::sleep(Duration::from_millis(50));
}
```

El bucle revisa el canal ADB (y el de Fastboot, por separado) con
`try_recv()` para no bloquearse en un solo canal. Si hay clave, la
conexión ADB autentica con RSA y reintenta; luego ejecuta
`getprop ro.product.model` por shell y muestra el modelo. Si no hay
clave, prueba sin autenticar.

## 10. Qué sigue después de este módulo

1. **Protocolo sync: (`push`/`pull`) — hecho, en `adb_sync.rs`:**
   `SyncClient` con LIST, STAT, SEND, RECV, DATA, DONE y QUIT.
   Falta sync v2 (STA2/LST2, compresión).
2. **shell v2:** servicio `shell,v2` con stdout y stderr separados
   y exit code real, en vez del shell v1 mezclado de `shell()`.
3. **Shell interactiva:** abrir `shell:` sin comando y escribir en
   el stream con `AdbStream::write()`, leyendo la salida con
   `read()`.
4. **Reintento tras *Deny*:** hoy, si el usuario pulsa *Deny* el
   teléfono cierra la conexión y es un error fatal. Se podría
   tratar la desconexión durante la espera de autorización como
   otro intento más, para que el diálogo vuelva a aparecer.
5. **Otros modos:** MTP y Download de Samsung (`samsung.rs`),
   EDL/Sahara/Firehose de Qualcomm (`qualcomm.rs`), Spreadtrum
   (`spreadtrum.rs`), MTK BROM/Preloader (`mediatek.rs`) y el
   protocolo DA de MTK tras `jump_da` (`mediatek_da.rs`: parser
   del fichero DA, `DaSession` legacy, `XFlashSession` V5 y
   `XmlSession` V6; quedan sin verificar el setup de la DA1, el
   salto a la DA2 y los IDs de comandos XFlash).
