# Crear paquetes experimentales del cliente

Para instalar sin herramientas de desarrollo, consulta [Instalar y probar](INSTALLATION.md).
Esta página es para mantenedores. Empaquetar no publica una release en GitHub.

## Requisitos

Usa el [toolchain Flutter/Rust fijado](PLATFORMS.md), Python 3.10 o posterior y
un checkout limpio y comiteado. macOS requiere un Mac con Apple silicon,
Xcode con su licencia aceptada y CocoaPods. Android requiere Java, SDK/NDK y
las herramientas `apksigner`, `aapt2` y `dexdump`. Configura `ANDROID_HOME` y el `PATH`
de Flutter y Java según tu instalación, y `JAVA_HOME` si Flutter no encuentra
ya un JDK (`flutter doctor -v`).

Los primeros paquetes se destinan a macOS Apple silicon y Android ARM64.
`BUILD.json` registra la versión mínima del sistema/SDK. Son experimentales:
la interfaz actual permite alta por invitación, emparejamiento y
exportación/restauración del kit de identidad, reposición de KeyPackages y
conversaciones con texto sin conexión y sincronización, contactos guardados,
adjuntos, revocación de dispositivos y exportación/importación cifrada del historial.
Cada candidato corresponde a su revisión registrada: estos cambios no
actualizan los binarios anteriores.

## Android: crear la clave de firma una sola vez

Desde la raíz del repositorio:

```sh
python3 scripts/package_clients.py init-android-key
```

Se crean `.local/signing/android-release.keystore` y
`.local/signing/android-signing.json`, con permisos privados. Git ignora ese
directorio. Las contraseñas se generan aleatoriamente y no pasan por los
argumentos de los comandos. El certificado solo contiene datos del proyecto.

Antes de publicar, conserva una copia cifrada de **ambos archivos** fuera del
checkout y [comprueba que se puede restaurar](#copiar-los-archivos-de-firma). Reutiliza esa clave en todas las actualizaciones: perderla impide
actualizar los APK instalados. No la regeneres por compilación ni la subas a
Git, releases o registros públicos. El comando no reemplaza un directorio de
firma existente. Referencia: [firma de aplicaciones Android](https://developer.android.com/studio/publish/app-signing).

## Compilar los paquetes

```sh
python3 scripts/package_clients.py build android \
  --signing-config .local/signing/android-signing.json
python3 scripts/package_clients.py build macos
```

La versión y el número de compilación se leen de `clients/flutter/pubspec.yaml`.
Es la compilación de la última beta publicada. Para la siguiente, indica un
`--build-number` mayor; Android no instala una compilación menor sobre la actual.
Después de publicar, sube el número de `pubspec.yaml` con un PR. `--flutter`
acepta la ruta del ejecutable Flutter. `--allow-dirty` es solo para candidatos
locales sin publicar y queda registrado en sus metadatos. La versión y el commit también llegan a la app
(`--dart-define`), que los muestra en su informe de diagnóstico; una
compilación local sin el script dice «local build». También le llega la hora del
commit, que solo sirve para reconocer un dispositivo con la fecha equivocada.

`apksigner` necesita un entorno Java. Sin `JAVA_HOME`, el asistente usa el JDK
con el que compila Flutter (`flutter config --jdk-dir` o el JDK incluido en
Android Studio). Si no arranca ningún entorno Java, se detiene antes de compilar
y pide `JAVA_HOME`, por ejemplo el JDK de Android Studio (`/Applications/Android
Studio.app/Contents/jbr/Contents/Home`).

Las compilaciones para publicar reducen el código de Android. El asistente lee el
resultado con `dexdump` y rechaza un paquete sin el método que la biblioteca de
Rust usa para informar al servicio de avisos, porque esa app se abriría pero nunca
avisaría. Antes de publicar, pasa también la
[aceptación de avisos sobre la app reducida](https://github.com/Ulzuhan/arveil/blob/main/clients/flutter/README.md#native-notification-and-external-viewer-acceptance).

Las compilaciones Android ejecutan Gradle sin daemon y compilan Kotlin dentro
del proceso de Gradle, así que no hace falta limpiar daemons entre dos
empaquetados. Cada compilación accede al SDK de Android mediante un directorio
temporal que se borra al terminar: un daemon que siguiera vivo con él rompía la
compilación siguiente con errores de classpath de Kotlin, y detener en su lugar
daemons compartidos puede interrumpir una compilación en otro checkout.

La compilación Android de producción rechaza la ausencia de firma. CI puede
usar las variables privadas `ARVEIL_ANDROID_KEYSTORE`,
`ARVEIL_ANDROID_STORE_PASSWORD`, `ARVEIL_ANDROID_KEY_ALIAS` y
`ARVEIL_ANDROID_KEY_PASSWORD` en lugar del JSON. Una clave de depuración o una
clave desechable de CI no sirve para publicar APK.

El asistente copia las fuentes visibles para Git a un directorio temporal aislado,
resuelve el lockfile comiteado, compila `lib/main.dart` en modo release,
sustituye rutas de fuentes, elimina símbolos nativos de depuración y
revisa el contenido descomprimido para detectar rutas personales y marcas de
configuración de pruebas. Si falla la compilación o revisión, no entrega un
paquete. Esta comprobación complementa el escaneo del repositorio; no es un
detector exhaustivo de secretos ni de malware.

La salida está en `dist/clients/<versión>+<compilación>/<plataforma>/`:

- `.apk` o `.zip` con `arveil.app`.
- `BUILD.json`: revisión, versión, arquitectura, sistema mínimo y estado de firma.
- `SHA256SUMS.txt`: hashes del paquete y sus metadatos.

Los registros, símbolos y candidatos sin verificar permanecen en `.local/client-builds/`. Solo los tres
archivos de salida deben adjuntarse a una release. Los directorios de salida
no se sobrescriben. macOS tiene firma ad hoc, sin Developer ID ni notarización.
En Android se verifican certificado de release, código nativo solo ARM64
(`arm64-v8a`), permiso de red y que el manifiesto no permita depuración.

CI comprueba ambas rutas de empaquetado. Su clave Android es desechable y su
APK de prueba no se sube como descarga. Los APK públicos siempre deben usar
la clave de firma mantenida.

`clients/flutter/integration_test/profile_upgrade_acceptance.dart` permite
probar en modo release una instalación Android desechable. Compílalo con
`ARVEIL_TEST_UPGRADE=create`, instala y arranca; después compila con
`ARVEIL_TEST_UPGRADE=reopen` y un número superior usando la misma firma.
Instala con `adb install -r` y arranca de nuevo. La señal fija
`ARVEIL_TEST_UPGRADE_OK:<fase>` confirma que SQLCipher abre la misma identidad
con la clave del sistema conservada entre procesos y reemplazos del APK.
No publiques esta compilación: genera después la app normal con el asistente.

## Publicar con dos órdenes

`scripts/release_clients.py` hace todos los pasos de abajo y los de
[Actualizaciones Android firmadas](CLIENT_UPDATES.md#anunciar-una-versión) para
una versión. Comprueba cada paso terminado en vez de repetirlo, así que una
orden se puede volver a ejecutar tras un fallo. Las claves no salen de este
equipo: el APK se firma en local y la contraseña de la clave de
actualizaciones se teclea en la terminal.

```sh
python3 scripts/release_clients.py prepare --tag clients-v0.1.0-beta.3 --build 21
python3 scripts/release_clients.py publish --tag clients-v0.1.0-beta.3
```

**`prepare`** crea un borrador en GitHub y no publica nada:
- exige un commit de `origin/main` cuyas ejecuciones de `CI` y `Repository hygiene` hayan terminado bien; otros workflows, como la comprobación diaria del anuncio publicado, no cuentan;
- rechaza un número de compilación menor que uno ya anunciado;
- compila los dos paquetes, o reutiliza los ya compilados para ese commit;
- los prepara con `SHA256SUMS-clients.txt`;
- escribe plantillas de notas, que no deben conservar ningún `TODO`;
- crea una prerelease en borrador, apuntada a ese commit exacto, con los paquetes y sus metadatos.

Todavía no firma nada, así que la oferta de la compilación actual se puede
renovar mientras pruebas el borrador.

`--revision` publica un commit anterior de `origin/main` cuyos paquetes ya
están compilados y probados, sin volver a compilarlos.

**`publish`** solo hace pública la release cuando todo lo que necesita está en su
sitio, porque después no se puede cambiar. En este orden:
- comprueba que el borrador conserva exactamente los bytes preparados;
- comprueba que la copia del tap está limpia y al día, y que la secuencia siguiente supera a la del repositorio de la web;
- te pide teclear el tag;
- firma el anuncio con la secuencia siguiente, para lo que pide la contraseña de la clave de actualizaciones, o reutiliza el de una ejecución anterior si le quedan al menos 30 días;
- adjunta el anuncio al borrador, vuelve a comprobar todos los archivos y publica la release.

Después:
- actualiza el cask de Homebrew;
- abre un pull request en el repositorio de la web, como se explica abajo.

Si la release ya es pública y su anuncio ha caducado o le quedan 7 días o menos,
`publish` firma una secuencia nueva solo para la web: sus comprobaciones
rechazarían el anterior.

### El pull request de la web

La web despliega sus propias versiones, así que ni `publish` ni `renew` escriben
en su rama principal ni en su servidor. Trabajan en un clon temporal, con Node y
npm instalados, y no tocan ninguna copia de la web en este equipo. La compilación de la web se
ejecuta en el equipo de firma, así que su rama principal debe ser código de
confianza. El pull request lleva el anuncio firmado, las redirecciones fijas `/download/…` con las reglas que las
prueban y las páginas que la propia web genera a partir de él.

1. Fusiona el pull request cuando pasen sus comprobaciones.
2. Publica una versión de la web, como explica su README.
3. Repite la misma orden. Comprueba que la web pública sirve el anuncio y que
   sus enlaces de descarga llevan a la release.

Mientras tanto, si repites la orden encuentra el pull request abierto en vez de
abrir otro. Si hubo que firmar otra vez el anuncio porque esperó demasiado, abre
un pull request nuevo e indica cuál hay que cerrar. Si la web ha cambiado y el
pull request tiene conflictos, borra su rama y repite la orden.

Un error HTTP distinto de 404 no se arregla con otra versión de la web: comprueba
[cómo trata la entrada de la web las peticiones del actualizador](TUNNEL.md#browser-integrity-check-excepción-y-vuelta-atrás).

Estos repositorios son públicos, así que los commits usan la dirección fijada en
esta copia con `git config --local user.email`. Si no hay ninguna, las órdenes se
detienen antes de firmar.

### Configuración del operador

La configuración del operador vive en `.local/release.json`, ignorado por Git.
Las secciones de la web y del tap son opcionales:

```json
{
  "signing_config": ".local/signing/android-signing.json",
  "update_config": ".local/distribution.json",
  "update_key": ".local/update-signing/update.pem",
  "web": {"repo": "<propietario/nombre de la web en GitHub>", "site": "https://<sitio>"},
  "tap": {"repo": "<copia del tap de Homebrew>", "cask": "Casks/arveil.rb"}
}
```

Las secciones siguientes describen los mismos pasos a mano.

### Renovar la oferta de una build publicada

Ejecútalo en el equipo de firma, en la copia cuya carpeta `.local/` tiene la configuración y el registro de secuencias:

```sh
python3 scripts/release_clients.py renew --tag clients-v0.1.0-beta.7
```

El comando usa los paquetes de `dist/` y las notas de `.local/releases/`. Si ya no están, descarga los archivos publicados y solo los acepta si coinciden con la oferta firmada y con la release. Un paquete local que no coincide con sus sumas detiene la renovación.

Contrasta los artefactos publicados y la oferta del repositorio de la web con el registro de firmas. Cuando quedan 30 días de vigencia o menos, o después de caducar, firma la secuencia siguiente, válida durante 60 días, y pide en el terminal la frase de paso de la clave de actualizaciones. Un anuncio público que el registro no conoce, o un error HTTP distinto de 404, detiene una firma nueva. Después pregunta antes de abrir [el pull request de la web](#el-pull-request-de-la-web); `--yes` omite esa pregunta.

Al reintentar se reutiliza el recibo firmado mientras le queden más de 30 días. La release inmutable de GitHub conserva su adjunto original. Cuando la web pública sirva la renovación, busca actualizaciones desde la build publicada.

El workflow `Beta update feed` comprueba diariamente la firma y la vigencia desde la distribución fijada en la build 28. Abre la issue «Renew the signed update announcement» cuando quedan 21 días, se pone en rojo con 7 y cierra la issue cuando el anuncio vuelve a estar vigente. GitHub detiene los workflows programados tras 60 días sin actividad en el repositorio, así que apunta también la fecha en un calendario.

Cuando la web pública sirva una secuencia nueva, abre un PR que suba `MIN_SEQUENCE`, en `.github/workflows/update-feed.yml`, a esa secuencia. El tag de referencia y el SHA-256 de su `BUILD-android.json` identifican la URL de actualizaciones, la clave pública y el canal. Cámbialos solo si cambia alguna de esas tres cosas en una build publicada. El hash se escribe a mano a propósito, porque detecta un archivo sustituido.

## Copiar los archivos de firma

Todo lo necesario para publicar la versión siguiente está en carpetas que Git
ignora, en un solo equipo. Guarda fuera de él dos copias cifradas y separadas:

- la de Android: `android-release.keystore` y `android-signing.json`, y la clave de subida a Google Play si es distinta;
- la de actualizaciones: `update.pem`, `sequences.json`, `.local/distribution.json`, `.local/release.json` y `.local/releases/`.

La contraseña de la clave de actualizaciones va en un gestor de contraseñas, no
en la copia.

Una copia vale cuando se ha restaurado. Restaura las dos en una carpeta temporal
fuera del checkout, en este equipo o en otro con los mismos archivos de trabajo:

```sh
python3 scripts/release_clients.py doctor --restored <carpeta>
```

El comando compara las claves, el registro, la configuración y las notas
restauradas con las que están en uso, estén donde estén dentro de la carpeta.
Pide la contraseña y comprueba que la clave de actualizaciones restaurada es la
que aceptan las apps publicadas. Después guarda la fecha y las últimas
secuencias firmadas en `.local/backup-check.json`. Borra la carpeta temporal al
terminar. No usa la red ni firma nada; no ensayes con `client_updates.py sign`,
porque produciría un anuncio auténtico.

Cada firma cambia el registro. Hasta que actualices la copia y repitas la orden,
`python3 scripts/release_clients.py doctor` termina con un error que nombra las
secuencias que le faltan a la copia. No puede comprobar una clave de Google Play
separada.

Un `android-signing.json` anterior a este cambio guarda la ruta absoluta del
almacén. Sustitúyela por `"keystore": "android-release.keystore"` para que una
copia restaurada use su propio almacén.

### Si se pierde o roban una clave

| Qué ocurre | Consecuencia | Qué hacer |
|---|---|---|
| Se pierde la clave de Android | Ningún APK nuevo se instala sobre los actuales. No tiene arreglo | Restaurar la copia. Sin copia, publicar una app nueva con otra clave; cada persona restaura en ella su kit de recuperación y su archivo de historial |
| Roban la clave de Android | Alguien puede crear un APK que Android acepta como actualización, aunque la app no lo ofrece sin la clave de actualizaciones | Avisar por los canales del proyecto y planificar el paso a una app nueva. No firmar más versiones con esa clave |
| Se pierde la clave de actualizaciones o su contraseña | Los clientes no aceptan más anuncios | Publicar una build con otra clave pública, firmada con la clave de Android e instalada a mano una vez |
| Roban la clave de actualizaciones | Con control de la web, alguien puede anunciar otro paquete. Android lo rechaza por su certificado; en macOS no hay una segunda barrera | Retirar el anuncio de la web, avisar y publicar una build con otra clave |
| Se pierde solo el registro de secuencias | `renew` y `publish` se detienen | Restaurarlo. Sin copia, firmar a mano con un `--sequence` mayor que el último publicado |

## Preparar el borrador en GitHub

Las releases del cliente usan tags **`clients-v<versión>`**, por ejemplo
`clients-v0.1.0-alpha.1`. Los tags `v*` corresponden al workflow de CLI/relay;
los del cliente no activan ese filtro, tampoco en revisiones antiguas.
El [filtro de tags de GitHub](https://docs.github.com/en/actions/reference/workflows-and-actions/workflow-syntax#onpushbranchestagsbranches-ignoretags-ignore)
y el script de publicación mantienen separadas ambas releases.

1. Verifica el `SHA256SUMS.txt` local de cada plataforma desde su directorio de
   salida con `shasum -a 256 --check SHA256SUMS.txt`. Comprueba que ambos
   `BUILD.json` indican el mismo commit y versión/compilación, con `dirty_source: false`.
2. Copia el ZIP y el APK probados a un directorio de preparación nuevo y vacío.
   Copia sus metadatos como `BUILD-macos.json` y `BUILD-android.json`, conservando
   el contenido. Deja fuera los registros, archivos de firma y símbolos de depuración.
3. Desde ese directorio, genera y verifica el manifiesto conjunto del cliente:

   ```sh
   shasum -a 256 arveil-*-macos-arm64.zip arveil-*-android-arm64.apk \
     BUILD-macos.json BUILD-android.json > SHA256SUMS-clients.txt
   shasum -a 256 --check SHA256SUMS-clients.txt
   ```

4. Crea una **prerelease en borrador** con el tag del cliente. Su destino debe
   ser el commit exacto de ambos metadatos, no una rama que pueda avanzar.
   Adjunta solo los dos paquetes, los dos metadatos y `SHA256SUMS-clients.txt`.
   Registra en las notas el alcance y las pruebas de aceptación descritas debajo.
   Adjunta también el anuncio de actualizaciones firmado
   ([actualizaciones firmadas](CLIENT_UPDATES.md)).
5. Cuando la release esté publicada, actualiza el
   [tap de Homebrew](https://github.com/kaicorplabs/homebrew-tap): en
   `Casks/arveil.rb`, pon en `version` la versión pública y la compilación
   (`0.1.0-beta.2,20`) y en `sha256` la del ZIP; después ejecuta `brew style` y
   `brew fetch --cask arveil` contra el fichero publicado.

El workflow de CLI/relay publica `SHA256SUMS-cli-relay.txt` con una lista
explícita de binarios y rechaza sobrescribir archivos de la release. Repetir
una subida con nombres duplicados falla: revisa la release existente antes
de reintentar. No uses `--clobber` para sustituir un paquete distribuido por
una compilación diferente.

Si un borrador aún sin publicar se preparó con `v*`, confirma primero que el
tag no existe, cambia el tag previsto a `clients-v*` y renombra su manifiesto
conjunto a `SHA256SUMS-clients.txt`. Actualiza las notas y verifica los hashes
remotos. Conserva los bytes originales y su revisión de origen. Corregir un
workflow en una rama posterior no modifica el guardado en el commit antiguo
de la release. No muevas un tag publicado para aparentar un origen más reciente.

## Aceptación antes de publicar

Registra commit, checksum, sistema/dispositivo y resultado de cada paso:

1. Sigue [la guía de instalación](INSTALLATION.md) en un entorno de usuario limpio.
2. Abre un perfil, completa el alta en un relay de prueba y cierra perfil y app.
3. Vuelve a abrir y comprueba el mismo alta sin introducir otra invitación.
4. Compila la siguiente versión, actualiza sobre la app existente y abre el perfil.
5. En macOS, registra los avisos de Keychain y si el usuario puede dar permiso.
   No autorices el acceso a todas las aplicaciones para forzar una prueba correcta.
6. En Android, verifica el mismo certificado y un número de compilación mayor.
   No desinstales ni borres datos para superar una prueba de actualización.
7. Revisa metadatos, checksums, contenido, documentación e higiene de Git.
   Publica solo artefactos comiteados y probados, con notas que expliquen su
   alcance experimental y los resultados reales.

El emulador no sustituye la aceptación en teléfono físico. Probar macOS en
local no acredita Gatekeeper en una descarga nueva. Conserva en privado las
invitaciones, endpoints reales, capturas que los muestren y compilaciones de
pruebas. La [matriz de plataformas](PLATFORMS.md) recoge los resultados.
