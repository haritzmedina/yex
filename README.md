# yex

Explorador de archivos ligero y ultrarrápido para Windows, escrito en Rust con
`eframe`/`egui`.

Repositorio: <https://github.com/haritzmedina/yex>

Icono de aplicación multi-resolución (`assets/yex.ico`, de 16 a 256 px), con
fuente vectorial en `assets/yex.svg`.

## Estado actual: v1.0.0 (Fase 18A completada)

## Rendimiento (Auditoría Fase 17)

Medidas reales sobre el binario `release` (`v1.0.0`) con `cargo test --release --test perf_audit -- --ignored --nocapture`:

| Escenario | Resultado |
| --- | --- |
| Arranque en frío GUI (escritorio oculto, 10.500 elementos) | **396.1 ms** |
| Memoria en reposo (WorkingSet / PrivateUsage) | **98.93 MB** / **109.48 MB** |
| CPU en reposo / fugas GDI y USER (ventana 3 s) | **0.000% CPU** · GDI 55 (`+0`) · USER 61 (`+0`) |
| Lectura + metadatos (10.500 elementos) | **14.93 ms** |
| Ordenación (10.500 elementos: Nombre / Tamaño / Fecha) | **0.10 ms** / **0.10 ms** / **0.73 ms** |
| Filtro `*test*` (10.500 elementos, 1.050 coincidencias) | **1.52 ms** |
| CLI `yex ls --json` (10.500 elementos, 2.604 KB JSON) | **123.4 ms** |
| CLI `yex search` (5.000 archivos / 5 niveles, 200 coincidencias) | **123.6 ms** (cancelación: **2.81 ms**) |

### Navegación

- Historial por pestaña (Atrás / Adelante / Subir / Recargar).
- Barra de dirección con *breadcrumbs* clicables; `Ctrl+L` / `Alt+D` la convierte
  en un campo editable con la ruta completa seleccionada automáticamente.
- `Ctrl+F` enfoca el filtro o la búsqueda y selecciona su contenido.
- Barra de ruta editable con soporte de variables de entorno (`%USERPROFILE%`).
- Rutas UNC (`\\servidor\recurso`) y URLs `smb://servidor/recurso`, normalizadas
  automáticamente. Las raíces de servidor (`\\servidor`) enumeran sus recursos
  compartidos en segundo plano con `NetShareEnum` y ocultan los recursos
  administrativos terminados en `$` salvo que se muestren los elementos ocultos.
- Breadcrumbs específicos para UNC (`\\servidor` → recurso → subcarpetas);
  **Subir** y `Alt+Arriba` desde un recurso vuelven a la lista de recursos del
  servidor. Las rutas UNC no se registran en `notify` y las miniaturas de red se
  cargan con menos concurrencia.
- Sección **RED** en la barra lateral, con **+ Conectar** para rutas UNC o
  `smb://`, enlaces guardados en `%APPDATA%\yex\config.toml` y menú
  contextual para abrirlos o eliminarlos.
- Si Windows devuelve un error de acceso o inicio de sesión (5, 86, 1326 o 1909),
  se muestra un diálogo SMB con usuario, contraseña y opción de recordar las
  credenciales en Windows (`WNetAddConnection2W`).
- *Type-ahead*: escribe una letra o prefijo para seleccionar el primer elemento
  correspondiente; repetir la misma letra salta al siguiente.
- Filtro rápido y búsqueda recursiva en subcarpetas, con comodines `*` y `?`
  (sin distinguir mayúsculas y minúsculas).
- `Ctrl+N` abre una nueva ventana; arrastrar una pestaña fuera de la barra también
  la abre en otra ventana. Menú contextual de pestaña para duplicar, cerrar otras
  o cerrar la actual.
- Vista de **doble panel** independiente con `F3`; `F6` cambia el panel activo.
- Cada panel puede mostrar una pestaña distinta y navegar por su cuenta.
- Los paneles visibles se vigilan con `notify` (debounce de 300 ms) y se
  recargan automáticamente cuando cambian sus carpetas.
- En doble panel se pueden arrastrar elementos entre paneles o sobre una carpeta
  del otro panel. Se mueven dentro de la misma unidad y se copian entre
  unidades o manteniendo `Ctrl`.
- Accesos rápidos de Windows (Inicio, Escritorio, Descargas, Documentos,
  Imágenes, Música y Vídeos) y unidades con su etiqueta de volumen real.
- Carpetas fijadas en `FIJADOS`, con opción de fijar o desfijar desde el menú
  contextual y desde Ajustes. Se guardan en `%APPDATA%\yex\config.toml`.
- Entrada **Papelera** en la barra lateral: lista los elementos en segundo plano
  con nombre, ubicación original, fecha de eliminación y tamaño, y permite
  restaurarlos, eliminarlos permanentemente o vaciar la papelera con confirmación.
- Restauración opcional de las pestañas de la última sesión al arrancar sin
  argumentos (`restore_session` y `last_session_tabs` en `config.toml`).
- Pestañas con forma real, cierre `×` integrado y barra superior con iconos y
  tooltips para navegación, búsqueda recursiva, vista previa, modo de vista y
  ajustes.
- Vistas **Detalles**, **Lista**, **Iconos pequeños** e **Iconos grandes**.
- Al ordenar por **fecha de modificación** o **creación**, carpetas y archivos se
  mezclan estrictamente por fecha; por nombre, tamaño y tipo las carpetas siguen
  apareciendo primero.
- Iconos nativos de Windows según la aplicación asociada a cada extensión
  (`SHGetFileInfoW`), con caché por extensión y carga en segundo plano para
  `.exe`, `.ico` y `.lnk`. Si falla, se usan los iconos vectoriales internos.
- Drag & drop externo: recibe archivos de Explorer/Chrome con resaltado del
  destino (carpeta actual o carpeta bajo el cursor) y permite arrastrar la
  selección fuera de yex hacia otras aplicaciones.
- En Detalles, columnas opcionales de tamaño, fecha de modificación, fecha de
  creación y tipo, configurables desde la cabecera o desde Ajustes.
- Tabla virtualizada y cuadrícula virtualizada, ambas ordenables.
- Doble clic o `Enter` para abrir carpetas y archivos.
- Pestañas con `Ctrl+T` / `Ctrl+W` y cambio con `Ctrl+Tab`.

### Operaciones de archivos

- Selección simple y múltiple (`Ctrl+clic`, `Shift+clic`, `Ctrl+A`).
- Copiar (`Ctrl+C`), cortar (`Ctrl+X`) y pegar (`Ctrl+V`).
- Copia y movimiento por bloques de 512 KB con cancelación instantánea: al
  cancelar se elimina el archivo parcial y nunca se espera a terminar un archivo
  grande. Los movimientos dentro de la misma unidad siguen usando `rename`.
- Panel de progreso anclado en la esquina inferior derecha, no bloqueante y con
  botón `—` para minimizarlo al indicador de la barra inferior. Al pulsar ese
  indicador se vuelve a desplegar.
- **Cola de transferencias**: las nuevas copias/movimientos esperan turno y
  arrancan al terminar la anterior. Cada tarea en cola ofrece `▶` para iniciarla
  en paralelo y `✕` para quitarla. La barra inferior resume el estado global
  (`Copiando 1 · 2 en cola`).
- Botones del panel con fondo sutil, esquinas redondeadas, hover claro y tooltip;
  cabecera con iconos de detalles/gráfica y minimizar. Las tareas activas tienen
  controles `⏸ Pausar` / `▶ Reanudar` y `✕ Cancelar`.
- Modo **compacto** por defecto y modo **detalles** opcional, guardado en
  `config.toml`, con velocidad, ETA y gráfica en tiempo real. El modo compacto
  no dibuja la gráfica y el panel minimizado no consume pintura.
- Progreso nativo **combinado** en el icono de la barra de tareas
  (`ITaskbarList3`), actualizado por un monitor independiente incluso con la
  ventana minimizada u oculta. Barra amarilla al pausar y limpieza al terminar.
- Con la ventana minimizada u oculta no se repinta la UI ni se ejecutan spinners
  animados; los repintados se limitan a las actualizaciones reales (~200 ms).
- Al cerrar la ventana con copias o movimientos activos se ofrece mantenerla
  abierta, cancelar y cerrar, o cerrar y continuar en segundo plano. En segundo
  plano se inician las tareas pendientes, la ventana se oculta y al terminar se
  muestra una notificación nativa de Windows antes de cerrar el proceso.
- Diálogo de conflicto de nombres con comparativa de origen y destino. Permite
  **Reemplazar** (`R`), **Omitir** (`O`) o **Mantener ambos** (`M`), creando
  `nombre (2).ext`; `A` activa la decisión para los siguientes conflictos.
- Renombrar con `F2` mediante diálogo.
- Crear carpeta con `Ctrl+Shift+N`.
- Enviar a la Papelera de reciclaje con `Supr` (`trash::delete_all`).
- Borrado permanente con `Shift+Supr`, siempre mediante confirmación explícita.
- Portapapeles nativo de Windows como `CF_HDROP` (`Ctrl+C` / `Ctrl+X`), con
  `Preferred DropEffect` para distinguir copiar de mover. `Ctrl+V` lee primero
  el portapapeles nativo y usa el interno como respaldo.
- Copia de rutas como texto con `arboard`.
- Menú contextual con Abrir, Copiar, Cortar, Pegar, Renombrar, Copiar ruta,
  integraciones de Windows, Propiedades y Eliminar.
- Menú contextual en el hueco vacío del visor: **Nuevo** (carpeta o archivo con
  Notepad++), Pegar, Terminal, Abrir en VS Code y Propiedades.
- Menús contextuales en accesos rápidos, fijados y unidades, con espacio libre y
  total de cada unidad y propiedades de disco con barra de uso.
- Botón **Propiedades de Windows…** en el diálogo de Propiedades, que abre el
  diálogo nativo del Explorador para archivos, carpetas y unidades.
- Barra inferior con progreso, número de elementos procesados y avisos de error.

### Integraciones de Windows

- Detección automática al arrancar y botón **Detectar programas** en Ajustes.
  Se buscan `Program Files`, `Program Files (x86)`, `LOCALAPPDATA` y el `PATH`.
- Cada integración se puede activar o desactivar y su ruta editar manualmente;
  todo se guarda en `%APPDATA%\yex\config.toml`.
- El menú contextual solo muestra integraciones activas cuyo ejecutable existe.
- **7-Zip**: abrir archivos comprimidos, extraer aquí o en una carpeta con el
  nombre del archivo, añadir a un `.7z` y abrir el asistente de compresión.
- **Notepad++**: editar archivos.
- **VLC**: reproducir o encolar audio, vídeo y carpetas.
- **Windows Defender**: analizar en segundo plano con `MpCmdRun.exe` y mostrar el
  resultado en una ventana al terminar.
- **Terminal**: CMD, PowerShell, CMD como administrador y PowerShell como
  administrador, para carpetas y para el espacio vacío de la carpeta actual.
- **Visual Studio Code**: abrir archivos, carpetas y la carpeta actual.

### Selección y propiedades

- Clic izquierdo en una zona vacía de la vista de archivos para deseleccionar.
- Selección por arrastre (*rubber-band*) desde un hueco libre, con rectángulo
  semitransparente azul y selección de todas las entradas que intersecta.
- La selección por rectángulo solo se inicia y actualiza si el puntero está en la
  capa del visor; nunca atraviesa modales, menús, barra lateral ni el panel de
  progreso.
- Los iconos grandes cargan miniaturas de imágenes en segundo plano con una
  caché LRU de 200 texturas como máximo.
- `Alt+Enter` abre directamente el diálogo nativo de **Propiedades de Windows**
  para la selección (uno o varios elementos). El menú contextual conserva
  **Propiedades** con el modal interno de ruta, tipo, tamaño exacto, fechas y
  atributos.
- El tamaño de una carpeta se calcula recursivamente en un hilo de trabajo y
  puede cancelarse al cerrar el diálogo.

### Búsqueda y vista previa

- Búsqueda recursiva con `ignore` en un hilo dedicado, activable con el botón
  **Recursivo** o `Ctrl+Shift+F`.
- Búsquedas cancelables al cambiar la consulta, navegar o cerrar la pestaña.
- Hasta 50.000 resultados, con indicación de truncado y de carpetas inaccesibles.
- Los resultados muestran el nombre y la carpeta relativa; se respetan las reglas
  de `.gitignore` y los filtros de visibilidad configurados en Ajustes.
- Patrones glob con `*` y `?` en el filtro local y en la búsqueda recursiva; el
  resto de consultas siguen usando coincidencia por subcadena.
- Panel de vista previa con `Alt+P`:
  - Texto, código, Markdown, JSON, TOML y otros formatos: primeros 64 KB.
  - Imágenes PNG, JPG y WebP decodificadas y reducidas en segundo plano.
  - Carpetas y otros archivos: ruta, tamaño exacto y fecha de modificación.

### Interfaz y ajustes

- Botón de ajustes `⚙` en la barra superior, con modal de **640×460** y pestañas
  laterales: **Apariencia**, **Archivos y vistas**, **Integraciones**,
  **Accesos rápidos** y **Actualizaciones**. Botón `✕` y `Esc` para cerrar.
- Tema **Sistema** (detectado con `dark-light`), **Claro** u **Oscuro** mediante
  botones segmentados, con tres niveles de superficie (base, contenido y
  elevada), bordes sutiles de 1 px y contraste coherente en ambos temas.
- Tipografía **Segoe UI Variable** o **Segoe UI** cargada una sola vez al
  arrancar, con **Cascadia Mono** o **Consolas** para tamaños, fechas y datos
  tabulares. Si no están disponibles se usa la fuente interna de `egui`.
- Breadcrumbs en forma de píldoras con hover redondeado y separadores
  vectoriales; las pestañas activas tienen acento superior y fondo elevado, y
  las filas de archivos usan esquinas redondeadas de 4 px y 27 px de altura.
- Interruptores estilo Windows 11 para visibilidad de archivos ocultos y del
  sistema, extensiones conocidas, carpetas primero, columnas, integraciones y
  **Restaurar pestañas al iniciar** (desactivado por defecto).
- Filas de ajuste con título y descripción a la izquierda y control a la derecha,
  separadas por divisores sutiles. Las integraciones muestran **Detectado** o
  **No encontrado** con estado visual verde/gris.
- Modo de vista y columnas visibles persistentes en la configuración.
- Sección **Integraciones** con botón de detección, activación y rutas editables.
- Botón **Importar de Windows** para traer los accesos fijados del Explorador
  mediante una única consulta PowerShell en segundo plano.
- El panel activo se resalta con borde de acento e indicador **ACTIVO**.
- La barra de estado indica qué panel tiene el foco.
- Navegación por teclado fluida: flechas, `Home`/`End`, `Enter`, `Backspace`,
  historial y operaciones de archivos. `Tab` alterna el panel izquierdo y derecho
  en modo doble panel.
- Todos los modales (conflictos, borrado, renombrar, nuevo archivo, propiedades,
  login SMB y ajustes) permiten moverse con `Tab`, `Shift+Tab` y flechas, activar
  con `Enter` o `Espacio`, muestran un anillo de foco y se cancelan con `Esc`.
  Al cerrarlos, el foco vuelve al visor de archivos.

Toda la E/S (lectura de directorios, observación del sistema de archivos,
etiquetas de volumen, detección de programas, importación de accesos de Windows,
búsqueda, miniaturas, cálculo del tamaño de carpetas, análisis de Defender,
transferencias por bloques con telemetría, drag & drop, papelera, listado y
acciones de la Papelera de reciclaje, filtrado de la sesión anterior, borrado,
renombrado, previsualizaciones, apertura de archivos y portapapeles) se ejecuta
en hilos de trabajo. La configuración se guarda de forma atómica mediante un
escritor dedicado. La UI solo recibe mensajes y repinta cuando llegan resultados.

## Atajos

| Tecla | Acción |
| --- | --- |
| `Flechas` / `Home` / `End` | Moverse por la lista |
| `Backspace` / `Alt+Arriba` | Subir de nivel |
| `Alt+Izquierda` / `Alt+Derecha` | Historial |
| Botones laterales del ratón | Atrás / Adelante |
| `F5` | Recargar |
| `Ctrl+A` | Seleccionar todo |
| `Ctrl+C` / `Ctrl+X` / `Ctrl+V` | Copiar / cortar / pegar |
| `Ctrl+Z` | Deshacer la última operación |
| `F2` | Renombrar |
| `Ctrl+Shift+N` | Nueva carpeta |
| `Supr` | Enviar a la Papelera |
| `Shift+Supr` | Eliminar permanentemente |
| `F3` | Activar/desactivar doble panel |
| `F6` | Cambiar el panel activo |
| `Tab` | Alternar entre panel izquierdo y derecho en doble panel |
| `R` / `O` / `M` | Reemplazar / omitir / mantener ambos en un conflicto |
| `A` | Aplicar la decisión a los siguientes conflictos |
| `Esc` | Cancelar el modal o la transferencia con foco |
| Arrastrar entre paneles | Mover en la misma unidad / copiar entre unidades |
| `Ctrl` + arrastrar | Copiar siempre |
| `Ctrl+Shift+F` | Activar/desactivar búsqueda recursiva |
| `Alt+P` | Mostrar/ocultar vista previa |
| `Ctrl+L` / `Alt+D` | Enfocar la barra de ruta |
| `Alt+Enter` | Propiedades nativas de Windows de la selección |
| `Ctrl+T` / `Ctrl+W` | Nueva pestaña / cerrar pestaña |
| `Ctrl+N` | Abrir una ventana nueva |
| `Ctrl+Tab` | Cambiar de pestaña |
| `Ctrl+F` | Enfocar y seleccionar el filtro o búsqueda |
| Escribir letras/números | Salto rápido al primer elemento que empieza por el prefijo |
| `Ctrl+Alt+H` | Abrir yex globalmente (con el acceso directo instalado) |

## Ejecutar

```powershell
cargo run
cargo run -- "E:\ruta\inicial"
```

También acepta archivos, rutas UNC, URLs `smb://` y el formato de Explorer,
abriendo la carpeta padre con el elemento seleccionado:

```powershell
yex.exe "C:\ruta\archivo.txt"
yex.exe /select,"C:\ruta\archivo.txt"
yex.exe "\\servidor\recurso"
yex.exe "smb://servidor/recurso"
```

El instalador registra **Abrir con yex** en el menú contextual de carpetas
y del fondo de una carpeta, solo para el usuario actual (`HKCU`). No cambia la
asociación predeterminada del Explorador de Windows.

## CLI headless

Los subcomandos siguientes no abren ninguna ventana, imprimen en `stdout` y
salen con código `0` o `1` si hay error. Son útiles para scripts y agentes de IA:

```powershell
yex ls <ruta> [--json] [--hidden] [--sort name|size|date]
yex search <ruta> <patrón> [--json] [--max-results N]
yex info <ruta> [--json]
```

`--json` devuelve un objeto con la ruta, el recuento y una lista de entradas con
nombre, ruta, tipo, tamaño y fechas ISO 8601. `search` mantiene la semántica de la
búsqueda de la interfaz (subcadena o comodines `*` y `?`) y reutiliza el motor de
`src/search.rs`. `info` incluye metadatos, tamaño recursivo de carpetas y si la
unidad es local o de red. La interfaz directa sigue funcionando:

```powershell
yex
yex .
yex open "C:\ruta" --select "archivo.txt"
```

## Actualizaciones automáticas

yex consulta la última release de
[GitHub](https://github.com/haritzmedina/yex/releases/latest) en segundo
plano. La opción **Comprobar actualizaciones al iniciar** está activada por
defecto (`auto_check_updates` en `config.toml`) y realiza una única comprobación
silenciosa por sesión, sin mostrar errores si no hay conexión o ya estás en la
última versión.

Cuando hay una versión nueva aparece un aviso clicable en la barra inferior.
El modal muestra las notas de la release y el botón **Actualizar y reiniciar**.
La descarga usa el asset `yex.exe` de la release, verifica que sea un
ejecutable PE (`MZ`), reemplaza el binario con `self-replace` y relanza la nueva
versión. También puedes buscar actualizaciones manualmente desde
**Ajustes → Actualizaciones**, que muestra la versión actual, el enlace al
repositorio y el estado de la comprobación.

### Publicar una nueva versión

1. Incrementa la versión en `Cargo.toml`, `crates\yex-shell-ext\Cargo.toml`,
   `build.rs`, `installer\yex.iss` y `packaging\msix\AppxManifest.xml`.
2. Ejecuta las comprobaciones (`cargo test --workspace --all-targets` y
   `cargo clippy --workspace --all-targets -- -D warnings`) y haz commit.
3. Crea y sube el tag:

```powershell
git tag v1.0.0
git push origin v1.0.0
```

El workflow `.github/workflows/release.yml` se ejecuta en `windows-latest`,
pasa `cargo test --workspace --all-targets`, compila en release (`yex.exe` y
`yex_shell_ext.dll`), genera `dist\yex-setup.exe` con Inno Setup,
`dist\yex-portable.zip`, el paquete MSIX (si `makeappx.exe` está disponible) y
`dist\SHA256SUMS.txt`, y publica la release en GitHub. El asset `yex.exe` es
imprescindible para las actualizaciones automáticas.

## Compilar y verificar

```powershell
cargo check --workspace
cargo test --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
cargo build --workspace --release
```

El ejecutable principal queda en `target\release\yex.exe` y la extensión COM de
Windows 11 en `target\release\yex_shell_ext.dll`.

`build.rs` incrusta el icono y los metadatos con `winresource`; para compilar
necesitas el compilador de recursos `rc.exe` del Windows SDK (incluido con
Visual Studio Build Tools).

## Distribución e instalación

### Microsoft Store (MSIX)

Instala **yex** directamente desde Microsoft Store (paquete `hmsoft.yex`). La
versión MSIX registra de forma nativa:

- **Menú contextual moderno de Windows 11** (*Abrir con yex* en carpetas y en el
  fondo de carpeta) mediante la extensión COM `IExplorerCommand`
  (`yex_shell_ext.dll`), sin modificar el registro de forma manual.
- **Alias de ejecución** (`yex.exe`) disponible en cualquier terminal sin tocar
  el `PATH`.

Para generar el paquete MSIX localmente:

```powershell
.\packaging\msix\build-msix.ps1
# Para probar el menú contextual en local con certificado autofirmado:
.\packaging\msix\build-msix.ps1 -SelfSign
```

El resultado queda en `dist\yex-1.0.0-x64.msix`.

### Winget

```powershell
winget install hmsoft.yex
```

Para generar o actualizar el Pull Request en `microsoft/winget-pkgs` tras
publicar la release en GitHub (requiere `wingetcreate`):

```powershell
.\packaging\winget\publish-winget.ps1 -Mode new -Version 1.0.0
.\packaging\winget\publish-winget.ps1 -Mode update -Version 1.0.0 -Submit -Token $env:GITHUB_TOKEN
```

### GitHub Releases

Descarga desde [Releases](https://github.com/haritzmedina/yex/releases/latest):

- `yex-setup.exe`: instalador Inno Setup por usuario (admite instalación
  silenciosa con `/VERYSILENT /SUPPRESSMSGBOXES /NORESTART`).
- `yex-portable.zip`: paquete portable con `yex.exe` y scripts PowerShell.
- `yex.exe`: ejecutable único autocontenido.
- `SHA256SUMS.txt`: sumas SHA-256 de verificación de todos los artefactos.

`cargo build --release` genera un único `yex.exe` autocontenido. El archivo
`.cargo/config.toml` enlaza el runtime de C de forma estática
(`target-feature=+crt-static`), así que el equipo destino no necesita Rust ni el
Visual C++ Redistributable. `build.rs` incrusta el icono multi-resolución de
`assets/yex.ico` y los metadatos del ejecutable (nombre, versión y descripción).

La configuración se guarda siempre en `%APPDATA%\yex\config.toml`, nunca en
el directorio de trabajo.

### Instalador rápido con PowerShell (sin administrador)

Copia `yex.exe` junto a `installer\install.ps1` o ejecuta el script desde el
repositorio después de compilar:

```powershell
cargo build --release
powershell -ExecutionPolicy Bypass -File .\installer\install.ps1
```

También acepta un acceso directo opcional en el Escritorio y modo silencioso:

```powershell
.\installer\install.ps1 -Desktop
.\installer\install.ps1 -Quiet
```

El script copia el ejecutable a `%LOCALAPPDATA%\Programs\yex\yex.exe`,
y crea `%APPDATA%\Microsoft\Windows\Start Menu\Programs\yex.lnk` con el
atajo global **Ctrl + Alt + H**. También registra las entradas de menú
contextual **Abrir con yex** para carpetas y para el fondo de una carpeta
en `HKCU\Software\Classes\Directory\shell\` y
`HKCU\Software\Classes\Directory\Background\shell\`, y añade
`%LOCALAPPDATA%\Programs\yex` al `PATH` del usuario (`HKCU\Environment`) para
poder ejecutar `yex` desde cualquier terminal. Windows registra el atajo desde
el acceso directo del Menú Inicio, sin dejar ningún proceso en segundo plano.

Para desinstalar:

```powershell
powershell -ExecutionPolicy Bypass -File .\installer\uninstall.ps1
```

Cierra `yex.exe`, elimina los accesos directos, las entradas del menú
contextual, la carpeta de instalación y el directorio del `PATH` del usuario.
La configuración de `%APPDATA%\yex` se conserva por si vuelves a instalarlo.

### Instalador con Inno Setup

El script `installer\yex.iss` instala por usuario en
`{localappdata}\Programs\yex` (`PrivilegesRequired=lowest`), empaqueta
`target\release\yex.exe`, crea los accesos del Menú Inicio y Escritorio
opcional, asigna `Ctrl + Alt + H` mediante `IShellLink`/`WScript.Shell` en
`[Code]` y añade el directorio de instalación al `PATH` del usuario.

1. Instala [Inno Setup 6](https://jrsoftware.org/isinfo.php).
2. Compila `cargo build --release`.
3. Abre `installer\yex.iss` con Inno Setup y pulsa **Compile**, o ejecuta:

```powershell
iscc .\installer\yex.iss
```

El instalador resultante queda en `dist\yex-setup.exe`. No requiere
permisos de administrador y el desinstalador elimina únicamente los archivos que
instaló, los accesos directos y las entradas del menú contextual; no vacía la
carpeta si contiene archivos ajenos y conserva la configuración.

> El atajo **Ctrl + Alt + H** forma parte del acceso directo del Menú Inicio. Si
> otro programa ya usa esa combinación, Windows puede no registrarlo; en ese caso
> cambia el atajo en las propiedades del acceso directo.

## Estructura

- `src/main.rs`: entrada, parseo del CLI y opciones de ventana.
- `src/cli.rs`: subcomandos headless, parseo de argumentos y salida JSON.
- `src/app.rs`: coordinación general, navegación, mensajes y atajos.
- `src/state/tab.rs`: estado, ordenación, filtros y selección de pestañas.
- `src/state/clipboard.rs`: portapapeles interno y operaciones de copiar/pegar.
- `src/ui/icons.rs`: iconos vectoriales, flechas de orden y separadores.
- `src/ui/theme.rs`: superficies, paleta y estilos de ambos temas.
- `src/ui/fonts.rs`: carga única de Segoe UI Variable/Segoe UI y monoespaciada.
- `src/ui/toolbar.rs`: barra superior, pestañas y navegación.
- `src/ui/transfer.rs`: panel anclado de progreso, velocidad y controles.
- `src/taskbar.rs`: progreso en la barra de tareas y notificaciones nativas.
- `src/ui/sidebar.rs`: accesos rápidos, fijados, papelera, unidades y red.
- `src/ui/views.rs`: vistas Detalles/Lista/Iconos, drag & drop y menús.
- `src/ui/modals.rs`: Ajustes, diálogos y Propiedades.
- `src/ui/trash_bin.rs`: modal de la Papelera de reciclaje.
- `src/util.rs`: utilidades compartidas de rutas, volúmenes y formato.
- `src/fs_ops.rs`: operaciones de sistema de archivos en segundo plano.
- `src/trash_bin.rs`: listado, restauración y purga de la Papelera en segundo plano.
- `src/undo.rs`: historial de deshacer y restauración en segundo plano.
- `src/watcher.rs`: observador `notify` con debounce.
- `src/native_clipboard.rs`: integración `CF_HDROP` con Windows.
- `src/file_icons.rs`: iconos nativos de Windows con caché por extensión/ruta.
- `src/network.rs`: rutas UNC, enumeración de recursos y autenticación SMB.
- `src/shell.rs`: diálogo nativo de propiedades de Windows (`ShellExecuteExW`).
- `src/updater.rs`: comprobación y aplicación de actualizaciones desde GitHub.
- `build.rs`: icono y metadatos del ejecutable con `winresource`.
- `.cargo/config.toml`: enlace estático del runtime de C en Windows.
- `assets/yex.svg`: fuente vectorial del icono.
- `assets/yex.ico`: icono multi-resolución de la aplicación, la ventana y el instalador.
- `assets/drag-preview.png`: previsualización del arrastre nativo.
- `installer/`: `install.ps1`, `uninstall.ps1` y `yex.iss` para Inno Setup.
- `crates/yex-shell-ext/`: extensión COM ligera (`yex_shell_ext.dll`) con `IExplorerCommand` para el menú contextual moderno de Windows 11.
- `packaging/msix/`: `AppxManifest.xml`, `build-msix.ps1` y `Assets/` PNG generados desde `assets/yex.svg`.
- `packaging/winget/`: `publish-winget.ps1` para automatizar la publicación con `wingetcreate`.
- `tests/perf_audit.rs`: suite de auditoría de rendimiento y estrés en escritorio oculto.
- `src/search.rs`: búsqueda recursiva cancelable con `ignore`.
- `src/preview.rs`: previsualizaciones asíncronas de texto e imágenes.
- `src/thumbnails.rs`: miniaturas asíncronas con caché LRU acotada.
- `src/integrations.rs`: detección y ejecución de programas instalados.
- `src/config.rs`: configuración TOML persistente con escritura atómica.
