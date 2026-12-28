# Poner en marcha un realm

Esta es la página de quien opera: cómo instalar el relay, ponerlo donde tu familia lo alcance, vigilarlo, respaldarlo y recuperarlo. Da por hecho una sola máquina en casa. Varios relays son el [ADR-007](adr/ADR-007-optional-realm-redundancy.md) y quedan fuera de V1.

Lo que el realm guarda y lo que no es la razón de que todo esto sea corto: sin texto plano, sin identificadores de grupo, sin tabla de conversaciones. Aun así, lo que guarda merece protección, porque basta para suplantar al realm: la clave de firma y la clave Noise bajo `server-secrets/`.

## Instalación

**Pruebas con Podman sin root.** La [guía de staging](../PODMAN.md) describe
el servicio persistente con systemd, imágenes por commit, actualizaciones,
backups y una prueba CLI contra el servidor remoto.

**Contenedor.** La imagen lleva el binario y nada más, ni siquiera una shell.

```
docker build -f relay/Dockerfile -t arveil-relay .
docker compose -f relay/compose.yaml up -d
```

**Imágenes versionadas.** Con etiquetas `v*`, `.github/workflows/relay-image.yml` publica
`ghcr.io/ulzuhan/arveil-relay:<versión>` para Linux x86-64 y ARM64, etiquetada
también con el commit completo y con procedencia firmada
(`gh attestation verify oci://ghcr.io/ulzuhan/arveil-relay:<versión> --owner
Ulzuhan`). El binario de cada imagen informa de ese commit con `-version`. Los
pull requests que tocan el relay compilan ambas arquitecturas sin publicar.
Con una etiqueta, no se compila ni se publica nada hasta que una persona
mantenedora aprueba la ejecución en el entorno `release` del repositorio.
Para código posterior a la release publicada, compila la revisión elegida
como arriba. Consulta la [preparación de la beta](BETA_READINESS.md) para
compatibilidad cliente/relay y orden de actualización.

**Identidad y verificación de la release.** Descarga los binarios de relay/CLI y
`SHA256SUMS-cli-relay.txt` juntos de la [release elegida](https://github.com/Ulzuhan/arveil/releases).
Comprueba las sumas y `gh attestation verify <binario> --repo Ulzuhan/arveil`
antes de instalar. Las nuevas compilaciones de release muestran la versión del
tag y el commit completo mediante `arveil-relay -version` y `arveil version`;
la imagen identifica la misma revisión. Las compilaciones locales conservan
versiones de desarrollo. Los artefactos originales v0.1.0 mostraban una versión
de desarrollo; su commit registrado permite identificarlos.

Elige un relay cuyas notas indiquen compatibilidad con los clientes instalados.
El relay/CLI público v0.2.0 admite la beta 6; sus pruebas de actualización
cerraron [#133](https://github.com/Ulzuhan/arveil/issues/133). Los avisos de la
beta 7 requieren código posterior compatible del relay con esquema 7, según
el [registro de beta](BETA_READINESS.md); los binarios v0.2.0 usan el esquema 5.
Crea una copia consistente antes,
actualiza el relay antes que los clientes que lo necesitan y conserva el binario
compatible con cada backup. Migrar un esquema no permite volver a abrir sus datos
con un binario antiguo.

**systemd.** Copia [`relay/packaging/arveil-relay.service`](https://github.com/Ulzuhan/arveil/blob/main/relay/packaging/arveil-relay.service), que corre con su propio usuario, con una sección de servicio endurecida y sus datos en `/var/lib/arveil`.

**A mano.** `arveil-relay -data-dir ./data -listen 127.0.0.1:8447`. La primera línea que imprime es la cadena de bootstrap; es lo que un dispositivo necesita para encontrar y autenticar el realm.

En cualquiera de los tres casos, lo primero tras arrancar es una invitación por persona:

```
arveil-relay invite -data-dir /var/lib/arveil
```

Imprime el token (`invite:`) y un enlace de alta (`link:`) que lleva a la vez el realm y la invitación, dibujado como código QR en una terminal ([ADR-012](adr/ADR-012-qr-codes-and-links.md)). El enlace abre `https://arveil.kaicorplabs.com` salvo que `-link-base` indique otra página; la invitación va en el fragmento de la URL, que ningún servidor web recibe. El relay guarda el endpoint que anuncia primero en `advertised-endpoint`, dentro del directorio de datos, y `invite` lo usa salvo que `-url` diga otro.

## Cómo llega la gente

El canal es independiente del portador ([ADR-008](adr/ADR-008-carrier-independent-transport.md)): el handshake Noise autentica el realm y cifra todo lo que va dentro, así que lo que lo transporte no puede leerlo. Por eso aquí es aceptable un túnel que termina TLS, y en otro sitio no lo sería.

| Camino | Qué ejecutas | Qué cuesta |
|---|---|---|
| LAN | `-listen 0.0.0.0:8447 -advertise lan=ws://<host>:8447/v1/channel` | Nada sale de casa, y nada funciona fuera de casa |
| Tailscale | Lo mismo, atado a la dirección del tailnet y anunciado como `tailnet=` | El coordinador de tu tailnet sabe quién conecta con qué, y cuándo |
| Túnel de Cloudflare | `cloudflared tunnel run` apuntando a un proxy local, anunciado como `public=wss://realm.example.org/v1/channel`; sigue [la receta del túnel](TUNNEL.md) | Cloudflare ve metadatos de conexión y termina TLS; ve tramas opacas, nunca contenido |
| TLS en el relay | `-tls-cert cert.pem -tls-key key.pem`, anunciado como `wss://` | La renovación del certificado es tuya, y el puerto queda expuesto directamente. Solo habla HTTP/1.1. Con v0.2.0, deja que un proxy termine el TLS |

Anuncia varios y los clientes los prueban en orden, saltándose los que no contestan. Pon `public` primero si lo hay:

```
arveil-relay -advertise "public=wss://realm.example.org/v1/channel,lan=ws://192.0.2.10:8447/v1/channel"
```

La primera es la única dirección que se escribe en las invitaciones, las tarjetas de contacto y los códigos de vinculación, así que con `lan` delante solo funcionan dentro de casa. A cambio, los dispositivos que están en casa también prueban antes la ruta pública.

Detrás de un proxy todas las conexiones parecen venir del proxy, así que los límites por dirección dejan de separar a nadie. Activa `-trust-forwarded-for` **solo** si todas las conexiones llegan al relay a través de un proxy de confianza. El relay lee entonces la última entrada de `X-Forwarded-For`, la que añadió ese proxy, e ignora lo que un cliente escribiera antes; un cliente que pueda llegar al relay sin pasar por ese proxy aún podría declarar su propia dirección. Para los límites, las direcciones IPv6 se agrupan por /64, porque un cliente suele tener un /64 entero. Para el túnel de Cloudflare, sigue [la receta del túnel](TUNNEL.md), que separa la entrada pública de la de la tailnet.

## Vigilancia

`-admin-listen 127.0.0.1:9090` sirve `/healthz` y `/metrics`. Mantenlo fuera del túnel: nada de fuera lo necesita, y es el único endpoint que responde sin handshake.

- `/healthz` devuelve 200 cuando la base de datos responde, y 503 si no. `arveil-relay healthcheck` se lo pregunta, y es lo que ejecuta el health check del contenedor.
- `/metrics` es texto de Prometheus: conexiones, tramas, sobres guardados y barridos, blobs barridos, emparejamientos, avisos de notificación, fallos de almacenamiento y tamaños en disco. Totales de todo el relay, sin etiquetas, así que raspar ese endpoint no permite reconstruir quién habla con quién.

Pon una alerta en estas tres:

| Métrica | Alerta cuando |
|---|---|
| `arveil_store_errors_total` | Crece: no se pudo leer o escribir la base o un archivo |
| `arveil_last_sweep_timestamp_seconds` | Tiene más de 15 minutos (tres veces el `-sweep-interval` por defecto): no se están borrando los datos caducados |
| `arveil_free_bytes` | Queda menos de 1 GiB en el volumen del directorio de datos |

`arveil_database_bytes`, `arveil_database_wal_bytes` y `arveil_blob_bytes` dicen qué ocupa el espacio. Si el relay no puede leer un tamaño, su línea no aparece. `/healthz` sigue en 200 con el disco lleno a propósito: reiniciar el relay no libera nada, y aún puede entregar lo que guarda.

Cada fallo de almacenamiento deja además una línea en el registro, `<operación>: store error (sqlite_code=N)`, con `file=no-space`, `file=permission` o `file=other` si lo causó un archivo. Al dispositivo se le contesta que el relay ha fallado y lo intenta más tarde.

Los logs son deliberadamente escuetos. Un rechazo dice que saltó un límite, no qué dirección lo provocó, y las altas se registran con identificadores truncados.

## Límites

Las cuotas que importan para el almacenamiento son por mailbox y por identidad, y solo aplican cuando alguien ya es miembro. La cita de emparejamiento es lo único que puede tocar un desconocido, así que tiene sus propios topes:

```
-max-conns 256 -max-conns-per-addr 32 -max-pairings-per-addr 4 -pairing-window 10m
```

Son los valores por defecto. Pon `-max-conns-per-addr` por encima de lo que necesita una casa, o la gente detrás de la misma dirección se rechazará entre sí: cada dispositivo mantiene una conexión con la aplicación abierta y, con los avisos en segundo plano, otra durante todo el día.

Un buzón guarda como máximo 4.000 sobres y 256 MiB en espera para un dispositivo. A partir de ahí, los nuevos se rechazan con 429 y el remitente los conserva, hasta que el dispositivo lee su correo o caducan los más antiguos. No afecta a nadie más: la app del remitente sigue con los demás mailboxes y dice a su usuario de quién es el dispositivo que no recoge mensajes. Si es otro de los suyos, le dice que abra Arveil en él o que lo revoque.

Una cita rechazada, por el límite por dirección o por el tope global, se responde con 429. La app dice entonces que el servidor está limitando los intentos de vinculación desde esa red y que hay que esperar hasta diez minutos antes de generar otro código, porque un reintento dentro de la ventana se rechaza igual. Ese texto supone el `-pairing-window` por defecto; mantenlo en 10m o menos, o avisa a tus usuarios. Quienes salen por una misma dirección, como una casa o la dirección compartida de un operador móvil, comparten el cupo por dirección. Los demás 429 llegan a la app como un límite alcanzado, no como datos incorrectos: la cuota de blobs, los límites de las invitaciones y un mailbox lleno cuando alguien acepta una invitación de su dueño. En este último caso, la invitación queda pendiente y se puede volver a aceptar.

## Copias de seguridad

La base de datos es la fuente de verdad; los blobs son adjuntos que quizá los clientes ya no tengan. Respalda ambos con el relay en marcha:

```
arveil-relay backup -data-dir /var/lib/arveil -out /backups/arveil-$(date +%F).tar.gz
```

El archivo contiene las claves privadas del realm. Cífralo y guárdalo donde el realm no llegue, para que quien se lleve la máquina no se lleve también las copias.

`backup` comprueba el archivo que acaba de escribir y falla si falta la base o alguna de las dos claves del realm; `restore` rechaza un archivo así. El relay crea esas claves solo en su primer arranque. Si más tarde falta una, no arranca, porque una clave nueva dejaría fuera a todos los dispositivos: recupera el archivo de una copia.

**No sustituyas nunca `realm-signing.key` ni `realm-noise.key`**, tampoco por precaución. Los clientes reconocen el realm por ellas, y cambiar la clave Noise sin dejar fuera a todos los dispositivos todavía no está implementado. Si se filtra una, quien la tenga puede hacerse pasar por tu realm en la red, aunque no leer mensajes. La salida es un realm nuevo: empieza con un directorio de datos vacío y vuelve a dar de alta todos los dispositivos.

La restauración va a un directorio nuevo y nunca sobre uno vivo, porque mezclar dos estados haría retroceder revocaciones:

```
arveil-relay restore -in /backups/arveil-2026-09-04.tar.gz -data-dir /var/lib/arveil.new
systemctl stop arveil-relay
```

Antes de sustituir el directorio, compara sin imprimir sus contenidos las claves
`server-secrets/realm-signing.key` y `realm-noise.key` de ambos directorios.
Deben pertenecer al mismo realm. Mantén propietario y modo 0600. **Comprueba que
el reloj del servidor está en hora antes de arrancar el relay**: en cada arranque
sube sus dos contadores a la hora actual, y así quedan por encima de todo lo que
los clientes vieron después de la copia. Uno numera la lista de endpoints, y los
clientes rechazan una lista con un número menor; el otro numera los mensajes de
cada buzón, y un cliente nunca descarga un mensaje con un número menor que el
último que leyó. El relay deja un aviso en el registro si el reloj parece
equivocado. No rebajes ningún contador ni borres las claves o listas guardadas
por los clientes.

Los relays hasta v0.2.0, y las compilaciones hasta el commit `d2417aa`, no lo
hacen. Para restaurar en uno de ellos, con el relay parado:

1. Escribe en el `server-secrets/endpoint-sequence` restaurado (un entero
   decimal) el valor más alto que haya tenido, incluidos los arranques
   posteriores a la copia. Si se perdió, hay que recuperarlo antes de afirmar que
   la actualización de endpoints funciona; no adivines un valor.
2. Con el reloj en hora, ejecuta una de estas órdenes sobre el `realm.db`
   restaurado con `sqlite3`. Para el esquema 7:

   ```
   UPDATE mailboxes SET next_seq = MAX(next_seq, CAST(strftime('%s','now') AS INTEGER) << 20);
   ```

   Para el esquema 5 (v0.2.0), que numera todos los buzones juntos:

   ```
   UPDATE sqlite_sequence SET seq = MAX(seq, CAST(strftime('%s','now') AS INTEGER) << 20) WHERE name = 'envelopes';
   ```

   `SELECT MAX(version) FROM schema_migrations;` dice qué esquema es.

Después intercambia los directorios y arranca con el binario compatible con el
esquema de la copia:

```
mv /var/lib/arveil /var/lib/arveil.old && mv /var/lib/arveil.new /var/lib/arveil
systemctl start arveil-relay
```

Restaurar una copia antigua es visible para los clientes en vez de silencioso: un dispositivo que se recupera con su kit de identidad avisa de que el realm tiene un manifiesto más viejo que el suyo (invariante I-08), y los miembros refrescan manifiestos en cada sincronización. Eso es detección, no prevención.

## Actualizaciones

Haz una copia con el binario que está funcionando, para, sustituye el binario y arranca. El esquema solo se migra al arrancar el relay; `backup`, `invite` y `make-owner` no lo hacen nunca, y las dos últimas rechazan una base con otro esquema. Conserva el binario anterior hasta que la familia haya usado el nuevo, porque la base de datos no puede volver a un esquema anterior. Entre relays con el mismo esquema, para volver atrás basta el binario anterior sobre los mismos datos: la integración continua lo ensaya entre esta versión y `d2417aa`, los dos en el esquema 7.

Antes de migrar, el relay copia la base tal como estaba en `realm.db.pre-v7`, dentro del directorio de datos (el número es el del esquema nuevo), y anota la ruta en el registro. Si no puede hacer la copia, ni migra ni arranca. Solo contiene la base, así que no sustituye a la copia de seguridad. Bórrala a mano cuando la versión nueva lleve un tiempo funcionando: conserva mensajes cifrados y metadatos que el relay ya ha eliminado.

El esquema 6 del relay numera la cola de sobres por buzón y redondea las horas guardadas (parte 1 de la [ADR-015](adr/ADR-015-delivery-metadata-and-anonymous-sender.md)). Los clientes conservan sus cursores y no necesitan actualizarse. Un relay anterior al esquema 6 rechaza la base migrada; volver atrás significa restaurar la copia hecha antes de actualizar y perder lo que llegó después.

El esquema 7 del relay añade las claves de vigilancia de los avisos de actividad ([ADR-014](adr/ADR-014-relay-activity-notices.md)). Una sesión suscrita a avisos sigue abierta mientras el dispositivo la quiera; `-watch-idle` (diez minutos por defecto) cierra la que deja de enviar pings. Cada sesión así cuenta para `-max-conns` y `-max-conns-per-addr` (32 por defecto). `/metrics` informa de `arveil_activity_subscriptions` y `arveil_activity_notices_total`.

## Despliegue de invitaciones personales

Véase [permiso owner y despliegue](INVITATIONS.md). La candidata migra relay
4→5 y perfiles 7→8. Copia consistente, ensayo de restauración, relay compatible
primero y promoción del owner existente por ID completo. No abrir bases nuevas
con binarios antiguos. El panel administrativo completo no está implementado.
Compilar esta rama no equivale a actualizar producción.
