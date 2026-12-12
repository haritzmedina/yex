# hexplorer

Explorador de archivos ligero y ultrarrápido para Windows, escrito en Rust con
`eframe`/`egui`.

## Estado actual: Fase 6C completada

### Navegación

- Historial por pestaña (Atrás / Adelante / Subir / Recargar).
- Barra de ruta editable con soporte de variables de entorno (`%USERPROFILE%`).
- Filtro rápido y búsqueda recursiva en subcarpetas, con comodines `*` y `?`
  (sin distinguir mayúsculas y minúsculas).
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
  contextual y desde Ajustes. Se guardan en `%APPDATA%\hexplorer\config.toml`.
- Pestañas con forma real, cierre `×` integrado y barra superior con iconos y
  tooltips para navegación, búsqueda recursiva, vista previa, modo de vista y
  ajustes.
- Vistas **Detalles**, **Lista**, **Iconos pequeños** e **Iconos grandes**.
- En Detalles, columnas opcionales de tamaño, fecha de modificación, fecha de
  creación y tipo, configurables desde la cabecera o desde Ajustes.
- Tabla virtualizada y cuadrícula virtualizada, ambas ordenables.
- Doble clic o `Enter` para abrir carpetas y archivos.
- Pestañas con `Ctrl+T` / `Ctrl+W` y cambio con `Ctrl+Tab`.

### Operaciones de archivos

- Selección simple y múltiple (`Ctrl+clic`, `Shift+clic`, `Ctrl+A`).
- Copiar (`Ctrl+C`), cortar (`Ctrl+X`) y pegar (`Ctrl+V`).
- Resolución automática de conflictos: `archivo - copia.ext`,
  `archivo - copia (2).ext`, etc.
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
- Barra inferior con progreso, número de elementos procesados y avisos de error.

### Integraciones de Windows

- Detección automática al arrancar y botón **Detectar programas** en Ajustes.
  Se buscan `Program Files`, `Program Files (x86)`, `LOCALAPPDATA` y el `PATH`.
- Cada integración se puede activar o desactivar y su ruta editar manualmente;
  todo se guarda en `%APPDATA%\hexplorer\config.toml`.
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
- Los iconos grandes cargan miniaturas de imágenes en segundo plano con una
  caché LRU de 200 texturas como máximo.
- `Alt+Enter` o **Propiedades** en el menú contextual abre un modal con ruta,
  tipo, tamaño exacto, fechas de creación/modificación/acceso y atributos.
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

- Botón de ajustes `⚙` en la barra superior, con modal persistente.
- Tema **Sistema** (detectado con `dark-light`), **Claro** u **Oscuro**.
- Visibilidad de archivos ocultos y protegidos del sistema, desactivada por
  defecto y aplicada también a la búsqueda recursiva.
- Opción para ocultar extensiones conocidas en la tabla.
- Modo de vista y columnas visibles persistentes en la configuración.
- Sección **Integraciones** con botón de detección, activación y rutas editables.
- Botón **Importar de Windows** para traer los accesos fijados del Explorador
  mediante una única consulta PowerShell en segundo plano.
- El panel activo se resalta con borde de acento e indicador **ACTIVO**.
- La barra de estado indica qué panel tiene el foco.
- Navegación por teclado fluida: flechas, `Home`/`End`, `Enter`, `Backspace`,
  historial y operaciones de archivos.

Toda la E/S (lectura de directorios, observación del sistema de archivos,
etiquetas de volumen, detección de programas, importación de accesos de Windows,
búsqueda, miniaturas, cálculo del tamaño de carpetas, análisis de Defender,
copia/movimiento recursivo, drag & drop, papelera, borrado, renombrado,
previsualizaciones, apertura de archivos y portapapeles) se ejecuta en hilos de
trabajo. La configuración se guarda de forma atómica mediante un escritor
dedicado. La UI solo recibe mensajes y repinta cuando llegan resultados.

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
| `F2` | Renombrar |
| `Ctrl+Shift+N` | Nueva carpeta |
| `Supr` | Enviar a la Papelera |
| `Shift+Supr` | Eliminar permanentemente |
| `F3` | Activar/desactivar doble panel |
| `F6` | Cambiar el panel activo |
| Arrastrar entre paneles | Mover en la misma unidad / copiar entre unidades |
| `Ctrl` + arrastrar | Copiar siempre |
| `Ctrl+Shift+F` | Activar/desactivar búsqueda recursiva |
| `Alt+P` | Mostrar/ocultar vista previa |
| `Ctrl+L` / `Alt+D` | Enfocar la barra de ruta |
| `Alt+Enter` | Propiedades del elemento seleccionado |
| `Ctrl+T` / `Ctrl+W` | Nueva pestaña / cerrar pestaña |
| `Ctrl+Tab` | Cambiar de pestaña |

## Ejecutar

```powershell
cargo run
cargo run -- "E:\ruta\inicial"
```

## Compilar y verificar

```powershell
cargo check
cargo test
cargo clippy --all-targets
cargo build --release
```

El ejecutable final queda en `target\release\hexplorer.exe`.

## Estructura

- `src/main.rs`: entrada y opciones de ventana.
- `src/app.rs`: coordinación general, navegación, mensajes y atajos.
- `src/state/tab.rs`: estado, ordenación, filtros y selección de pestañas.
- `src/state/clipboard.rs`: portapapeles interno y operaciones de copiar/pegar.
- `src/ui/icons.rs`: iconos vectoriales.
- `src/ui/theme.rs`: temas, colores y estilos.
- `src/ui/toolbar.rs`: barra superior, pestañas y navegación.
- `src/ui/sidebar.rs`: accesos rápidos, fijados y unidades.
- `src/ui/views.rs`: vistas Detalles/Lista/Iconos, drag & drop y menús.
- `src/ui/modals.rs`: Ajustes, diálogos y Propiedades.
- `src/util.rs`: utilidades compartidas de rutas, volúmenes y formato.
- `src/fs_ops.rs`: operaciones de sistema de archivos en segundo plano.
- `src/watcher.rs`: observador `notify` con debounce.
- `src/native_clipboard.rs`: integración `CF_HDROP` con Windows.
- `src/search.rs`: búsqueda recursiva cancelable con `ignore`.
- `src/preview.rs`: previsualizaciones asíncronas de texto e imágenes.
- `src/thumbnails.rs`: miniaturas asíncronas con caché LRU acotada.
- `src/integrations.rs`: detección y ejecución de programas instalados.
- `src/config.rs`: configuración TOML persistente con escritura atómica.
