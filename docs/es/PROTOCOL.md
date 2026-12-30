# Protocolo de aplicación y flujos

**Estado:** borrador de diseño v0.4. No constituye un protocolo listo para interoperabilidad o producción. [Modelo de dominio](DOMAIN_MODEL.md) · [Amenazas](THREAT_MODEL.md) · [ADR-008](adr/ADR-008-carrier-independent-transport.md).

*English version: [../PROTOCOL.md](../PROTOCOL.md)*

## 1. Capas y responsabilidades

```text
Evento de aplicación
  → MLS (conversación/grupo, autenticación de dispositivo)
  → sobre HPKE independiente para cada dispositivo receptor
  → frame CBOR versionado dentro del canal Noise dispositivo↔realm
  → WebSocket sobre el carrier disponible: LAN, tailnet, túnel, Internet
  → TLS opcional con validación WebPKI; no aporta seguridad al protocolo
```

El canal Noise autentica mutuamente dispositivo y realm y protege frames, identificadores y credenciales de la API frente a cualquier intermediario del carrier, incluidos túneles y CDNs que terminan TLS. MLS protege contenido y membresía criptográfica. HPKE exterior oculta al relay cabeceras MLS y bytes comunes entre destinatarios; no autentica por sí mismo a la persona remitente ni proporciona anonimato. El protocolo de identidad autentica las claves que consume MLS, las claves exteriores y la clave estática Noise de cada dispositivo. TLS solo facilita atravesar proxies y middleboxes; ningún requisito de seguridad depende de dónde termine. Perfil del canal en [ADR-008](adr/ADR-008-carrier-independent-transport.md#perfil-técnico-del-canal).

MLS usa su codificación definida por el estándar. Los objetos propios firmados emplearán un perfil CBOR determinista estricto: claves, tipos, límites, enteros y representación de bytes definidos, sin claves duplicadas. Firma sobre contexto de protocolo + versión + bytes canónicos. Los parsers rechazan representaciones alternativas; no firmar JSON reserializado ni asumir que cualquier Protobuf es canónico.

Perfil criptográfico candidato: MLS `MLS_128_DHKEMX25519_AES128GCM_SHA256_Ed25519`, suite obligatoria de MLS 1.0 y declarada por OpenMLS ([RFC 9420, sección 17.1](https://www.rfc-editor.org/rfc/rfc9420#section-17.1)); identidad Ed25519; HPKE X25519/HKDF-SHA256/AES-128-GCM mediante biblioteca compatible con RFC 9180. No se implementan primitivas ni variantes propias. La selección exacta debe quedar validada con vectores, dependencias y revisión antes de congelar v1. No se anuncia seguridad postcuántica.

## 2. Versionado y objetos

Todo framing lleva `protocol_version`; las capacidades requeridas son autenticadas dentro de objetos firmados o E2EE. Una versión mayor desconocida o una capacidad obligatoria ausente devuelve incompatibilidad. No existe negociación hacia plaintext. Se establecen longitudes máximas antes de reservar memoria o interpretar CBOR/MLS.

```text
DeviceCredential {
  version, identity_root_public_key, device_id,
  mls_signature_public_key, transport_noise_public_key,
  envelope_hpke_public_key, validity, allowed_uses,
  root_signature
}

RealmEndpointList {               # firmado por la clave de firma del realm
  version, realm_id, sequence, realm_noise_public_key,
  previous_noise_public_key_valid_until,   # no implementado todavía
  endpoints[{ kind: lan | tailnet | public | admin,
              url, priority, valid_until }],
  realm_signature
}

DeviceManifest {
  version, identity_id, manifest_sequence, previous_manifest_hash,
  active_credential_hashes, revoked_credential_hashes,
  root_signature
}

DeliveryRequest {                 # visible al relay
  protocol_version, mailbox_id, delivery_id,
  requested_expiry, hpke_enc, ciphertext
}

InnerPayload {                    # dentro de HPKE
  version, kind, payload_bytes, padding
}

ApplicationEvent {                # dentro de MLS
  version, event_id, conversation_id,
  event_kind, author_device_id, client_created_at,
  body, optional_references
}
```

`hpke_enc` es la salida de encapsulación de la biblioteca, no una clave privada. `transport_noise_public_key` es una clave X25519 estática propia, no derivada de la clave de firma. La capability de escritura viaja como campo de frame dentro del canal Noise, nunca en URL, cabeceras HTTP, cookies ni logs. El contexto HPKE vincula versión, realm, mailbox y delivery ID como información autenticada; el perfil exacto de codificación debe fijarse. Una vez preparado el sobre, los campos autenticados no se modifican en un reintento. El servidor puede aplicar una caducidad efectiva menor y declararla en su respuesta.

`kind` puede indicar MLS, vinculación de dispositivos o transferencia de historial, pero no se expone en el framing exterior. La identidad declarada en un evento DEBE coincidir con la leaf autenticada por MLS; no se confía en `author_device_id` por sí solo. `client_created_at` es informativo: no prueba el orden ni evita replay.

El texto, título de grupo, roster, descriptores de archivos y recibos quedan dentro de la protección E2EE. Los IDs de evento se usan para deduplicación local; no se copian al ID exterior común de todos los destinatarios.

## 3. Bootstrap del realm e identidad

1. El operador inicializa la clave de firma del realm, su clave estática Noise y una credencial administrativa independiente. Publica un `RealmEndpointList` inicial. Crea una invitación de un uso con caducidad y rol mínimo.
2. El QR incorpora versión, hash de la clave de firma del realm, `RealmEndpointList` inicial o su hash, un endpoint de arranque y el secreto de invitación. Se entrega por un canal confiable; una firma del mismo servidor no vuelve confiable un QR sustituido.
3. El cliente abre un canal Noise contra el endpoint de arranque. El handshake solo prospera si la clave estática del realm coincide con la certificada por la clave de firma cuyo hash trae el QR. Durante el bootstrap el dispositivo usa una clave Noise recién generada que después se incluirá en su credencial. TLS, si existe, se valida con WebPKI ordinario y no sustituye este paso.
4. El cliente crea raíz e identidad local o usa una ya existente. Genera claves nuevas de dispositivo y firma su credencial/manifiesto desbloqueando la raíz.
5. Consume la invitación y registra los materiales públicos. La prueba de posesión de la clave Noise es el propio handshake; la de las demás claves se aporta por firma dentro del frame. Token consumido y membresía nueva se confirman atómicamente.
6. Guarda el realm, su clave de firma y la lista de endpoints; prepara el kit y publica KeyPackages/rutas según permisos. La membresía no verifica aún a ningún contacto.

La sesión de transporte coincide con la vida del canal Noise: no hay tokens de sesión reutilizables. El realm autoriza la conexión al asociar la clave estática del iniciador con una credencial activa de un miembro; una credencial revocada cierra el canal. Nunca se usa una firma genérica de bytes controlados por el servidor con la raíz personal.

**Estados de sesión implementados (M0.3).** El relay clasifica un canal por la clave estática Noise del iniciador: una clave desconocida abre una sesión *provisional* que solo puede enviar `invite_redeem`, `endpoint_list_get` y `ping`; una clave ligada a una credencial activa abre una sesión *miembro*; una credencial revocada o caducada se rechaza antes del mensaje 2. `invite_redeem` lleva el token de invitación, la credencial firmada y el primer manifiesto (secuencia 1, que lista esa credencial); el relay verifica la firma de la raíz, comprueba que `transport_noise_public_key` de la credencial coincide con la clave estática de la sesión, y consume la invitación, crea la membresía y guarda credencial y manifiesto en una sola transacción.

**Entrega implementada (M0.4).** `mailbox_create` devuelve un identificador de mailbox aleatorio de 16 bytes con una capability de lectura y otra de escritura de 32 bytes; el relay guarda solo hashes SHA-256 de las capabilities. `envelope_put` lleva mailbox, capability de escritura, identificador de entrega (1–32 bytes, elegido por el remitente), caducidad solicitada, `hpke_enc` y ciphertext; un reintento con bytes idénticos es idempotente, un cuerpo distinto bajo el mismo identificador es conflicto (409), los sobres por encima de 256 KiB más cabeceras se rechazan (413) y una mailbox admite como máximo 4 000 sobres en cola y 256 MiB (429). `envelope_fetch` pagina por una secuencia opaca creciente, numerada por mailbox desde el esquema 6 del relay; una página lleva como máximo 100 sobres y 520 KiB, así que puede traer menos de los pedidos aunque queden más, y el cliente sigue pidiendo hasta recibir una vacía; `envelope_ack` borra los sobres nombrados. La caducidad efectiva se redondea hacia abajo (al día UTC para duraciones de dos días o más, a la hora o al minuto por debajo) y se declara en la respuesta, para que la base del relay no guarde horas de llegada al segundo (parte 1 de la [ADR-015](adr/ADR-015-delivery-metadata-and-anonymous-sender.md)). El sobre exterior es HPKE en modo base con `info = "arveil/envelope/v1"` y AAD `{version, realm_id, mailbox_id, delivery_id}` en CBOR determinista; la carga interior se rellena hasta buckets de 256 B, 1 KiB, 4 KiB, 16 KiB, 64 KiB y 256 KiB.

**Adjuntos implementados (M1.5).** `blob_upload_begin { size }` devuelve un identificador de blob aleatorio de 16 bytes y una capability de lectura de 32 bytes; `blob_chunk` añade trozos contiguos de hasta 60 KiB a un fichero de staging; `blob_commit { ciphertext_hash, requested_expiry }` verifica tamaño y SHA-256, hace fsync, renombra al directorio final y marca la fila como confirmada (TTL por defecto 30 días, cuota por miembro 200 MiB, ficheros de hasta 25 MiB); `blob_fetch` lee rangos con la capability y responde 410 una vez caducado. Un reconciliador elimina ficheros sin fila confirmada. El cliente cifra el fichero completo con AES-256-GCM bajo una FileKey y un nonce aleatorios con `aad = "arveil/file/v1"`, y envía `FileDescriptor { version, blob_id, read_capability, file_key, nonce, ciphertext_hash, size, name, mime }` como evento `file` dentro de MLS. Los receptores verifican el hash y la etiqueta AEAD antes de escribir bajo un nombre base saneado.

### Endpoints y carriers

**Formatos implementados (M0.2).** La lista firmada viaja como `SignedObject { context: tstr, body: bstr, signature: bstr(64) }`, con `signature = Ed25519(u16be(len(context)) || context || body)`, `context = "arveil/endpoint-list/v1"` y `body` la codificación CBOR determinista de `RealmEndpointList` (campos `version`, `realm_id`, `sequence`, `realm_noise_public_key`, `endpoints[{kind, url, priority}]`). `realm_id = SHA-256("arveil/realm-id/v1" || clave pública de firma del realm)`. La cadena de bootstrap de la fase 0, precursora del QR, es `arveil-bootstrap:v0:<realm_id>:<signing_pub>:<noise_pub>:<url>` en hexadecimal. Los frames son `{ id, payload }` en CBOR con el payload etiquetado externamente por nombre de variante; los fragmentos llevan una cabecera de un byte (bit 0 = último) dentro de mensajes Noise de 65 535 bytes como máximo.

**Enlaces implementados (ADR-012 §1-2).** Unirse, vincular un dispositivo y añadir un contacto comparten un payload: el mapa CBOR determinista `{version: 1, kind, realm_signing_key, realm_noise_key, url, …}` codificado en base64url sin relleno, de 600 bytes como máximo y rechazado antes de analizarlo si es mayor. Viaja como el enlace `https://<base>/<kind>#<payload>` (la base por defecto es `https://arveil.kaicorplabs.com`; el payload va en el fragmento, que ningún servidor web recibe), como URL `arveil:<kind>#<payload>`, como código QR del enlace con corrección de errores M, o pegado tal cual. El cliente nunca descarga un enlace: lo lee, y calcula `realm_id` a partir de la clave de firma en vez de fiarse de uno copiado. Un payload `join` añade `invitation` (32 bytes); `arveil-relay invite` lo imprime como `link:` tras el token `invite:` y dibuja su QR en una terminal. Los campos que añada una versión posterior se ignoran; una `version` mayor se comunica como un código más nuevo. Las cadenas anteriores se siguen aceptando al pegarlas.

**Apertura implementada (ADR-012 §5).** En Android la app declara `https://arveil.kaicorplabs.com/{join,link,contact}` como App Links verificados, así que al tocar uno de esos enlaces se abre la app sin cargar la página, una vez que el sitio publica su `assetlinks.json`; las dos plataformas aceptan además el esquema `arveil:`, que usa el botón «Abrir en Arveil» de la página (macOS no tiene enlaces universales sin un Apple Developer ID). A la app solo llega el texto del enlace. Una invitación rellena el formulario de alta, un código de vinculación rellena «Vincular con mi otro dispositivo» y una tarjeta de contacto muestra a quién nombra; cada uno espera a que la persona pulse. Un código pensado para un dispositivo sin identidad, abierto en uno que ya la tiene, se rechaza con una explicación.

Un realm es alcanzable por varias vías a la vez. El cliente conserva el `RealmEndpointList` de mayor `sequence` conocido, rechaza retrocesos y firmas inválidas, y solicita la lista vigente al abrir cualquier canal. Ordena los endpoints por `priority`, normalmente LAN, después tailnet, después público, y cambia de uno a otro cuando falla la conexión o el handshake; un endpoint equivocado u hostil no compromete nada, porque solo produce un handshake fallido. Los frames administrativos se aceptan únicamente en endpoints de tipo `admin`.

El carrier no forma parte del contrato: LAN directa, tailnet de Tailscale, puertos expuestos, Tailscale Funnel, Cloudflare Tunnel o un VPS con passthrough TCP transportan los mismos frames. Un intermediario que termina TLS observa IP, tiempos, tamaños y número de conexiones; no observa frames, identificadores ni credenciales. La comparación por carrier está en [ADR-008](adr/ADR-008-carrier-independent-transport.md#qué-ve-cada-intermediario-con-este-diseño). Con varios relays independientes, cada relay tiene su propia lista; véase [ADR-007](adr/ADR-007-optional-realm-redundancy.md).

## 4. Verificación de contactos y rutas

El primer contacto intercambia raíz/fingerprint por QR o canal externo fiable. Un contacto obtenido solo del directorio permanece «sin verificar». Cambiar de raíz exige advertencia y reverificación; mantener el mismo nombre no conserva confianza.

El cliente verifica credencial raíz, manifiesto vigente respecto a su máximo conocido, prueba de posesión, validez y vínculos de claves. Una secuencia inferior se rechaza; dos manifiestos distintos con la misma secuencia constituyen conflicto. Una cadena firmada no garantiza que sea la última si un servidor oculta actualizaciones. Los clientes comparten hashes/máximos conocidos por canales autenticados para detectar inconsistencias, sin prometer detección bajo aislamiento total.

Un `RouteBundle` firmado por el dispositivo vincula su clave HPKE, el realm o relay de destino identificado por su clave de firma, mailbox, capability y generación. No incluye URLs: el remitente las obtiene del `RealmEndpointList` de ese relay. Se intercambia por canal verificado o E2EE; no hay libreta pública por defecto. Distribuir una capability autoriza transporte, no la incorporación a conversaciones. V1 exige además que las entregas se publiquen por el canal Noise de un dispositivo miembro del relay: esto simplifica cuotas y hace visible al relay la identidad del solicitante. Un perfil anónimo de entrega requerirá otro ADR: la [ADR-015](adr/ADR-015-delivery-metadata-and-anonymous-sender.md) propone uno y las condiciones para adoptarlo.

**Verificación implementada (M3.2).** El número de seguridad entre dos identidades son ocho grupos de cinco dígitos de `SHA-256("arveil/safety-number/v1" || min(raíz_a, raíz_b) || max(raíz_a, raíz_b))`, de modo que ambas partes leen lo mismo en el mismo orden. Cubre identidades, no dispositivos: añadir o sustituir un dispositivo no lo cambia, y sustituir una identidad sí. Verificar fija la clave raíz de esa identidad donde se guardan las rutas, así que una ruta posterior que nombre otra raíz para ella se rechaza, tanto si llegó en un evento de roster como si se pegó a mano.

**Tarjetas de contacto y solicitudes implementadas (ADR-012 §4).** Una tarjeta de contacto es el payload `contact` de los enlaces anteriores: los campos de ruta del dispositivo (id de dispositivo, hash de credencial, clave raíz, buzón, capacidad de escritura, clave HPKE), 16 bytes aleatorios de `secret` que guarda el dispositivo que la creó y una autodescripción opcional que se muestra pero nunca se cree. «Mostrar mi código» crea una tarjeta válida diez minutos, una vez y mientras su pantalla esté abierta; «Compartir mi contacto» crea una válida 30 días hasta que se revoque. Abrir una tarjeta comprueba su ruta contra la credencial firmada por la raíz (§5) y empieza una conversación cuyo primer evento tras el roster es el evento de aplicación MLS `hello { secret?, name? }`, que los clientes anteriores descartan como tipo desconocido. En el lado que recibe, un Welcome abre la conversación como solicitud; quien la empezó es quien envía el primer roster que llega de un dispositivo sin hojas de nadie más por debajo, sin contar las de esta persona, porque otros miembros también envían uno [antes de retirar un dispositivo](#retirada). Se une sin preguntar cuando es esta identidad, otro de sus dispositivos ya es miembro o es un contacto que la persona eligió (`contacts.accepted`: una ruta guardada, una tarjeta abierta, una solicitud aceptada; los contactos de antes de este cambio cuentan como elegidos). Si no, espera Aceptar o Rechazar, y dice qué enlace compartido usó («usó tu enlace del …») o que no usó ninguno; una conversación rechazada se oculta y lo que llega para ella se descarta. Las conversaciones ya no se crean con una casilla: la verificación es por comparación, desde los detalles de la conversación, o en persona. El lado que escanea un código en persona marca esa raíz como verificada en persona; el lado que lo mostró lo hace cuando el hello devuelve el secreto en persona y la ruta del remitente queda vinculada a su credencial firmada por la raíz y a la hoja MLS que lo envió. La verificación sigue siendo una propiedad de la raíz, registrada junto con cómo se hizo (`verified_how`).

## 5. Grupos MLS, KeyPackages y autorización

Cada dispositivo genera sus propios KeyPackages estándar y conserva el material privado correspondiente en almacenamiento cifrado. Se publican en lote acotado y se reclaman una vez por una operación atómica del relay. Ante timeout se usa otro paquete; no se reutiliza uno dudoso. Un servidor malicioso puede repetir o agotar paquetes: la biblioteca, el estado local y los límites deben manejarlo sin confiar en la bandera `consumed` del relay.

La identidad se transporta en una credencial MLS con binding explícito a la credencial de dispositivo. El cliente comprueba que la clave de firma del KeyPackage y la leaf coinciden con la autorización raíz. Usar una `BasicCredential` con un nombre arbitrario no satisface esa validación. El formato exacto del binding es un entregable del spike.

**Vinculación implementada (ADR-012).** Las hojas siguen llevando una `BasicCredential` cuyo nombre es el id del dispositivo, así que la vinculación se comprueba donde se usa una ruta y no dentro de MLS. Antes de crear una conversación o añadir un dispositivo a partir de una ruta, el cliente pide al realm con `credential_get { identity_id, credential_hash }` la credencial que esa identidad registró con ese hash, y con `manifest_get` su manifiesto más reciente. Solo usa la ruta si la credencial verifica bajo la raíz de la ruta, su hash es el de la ruta, nombra el dispositivo y la clave de sobres de la ruta, permite el uso como hoja MLS y para sobres, y el manifiesto verificado bajo la misma raíz la da por activa. El KeyPackage reclamado debe estar firmado con la clave MLS de esa credencial y nombrar el mismo dispositivo. El realm entrega los dos objetos firmados pero no puede falsificar ninguno, así que una ruta alterada por el camino (otra clave de sobres, otro hash) se rechaza antes de reclamar ningún KeyPackage o enviar nada. Las rutas que llegan en un evento de roster vienen de miembros dentro del grupo cifrado y no se vuelven a comprobar; una credencial MLS propia que lleve la credencial de dispositivo firmada queda como trabajo futuro.

### Creación y alta

1. El creador verifica identidades y dispositivos iniciales, obtiene KeyPackages y crea grupo con ID aleatorio y política autenticada.
2. El dispositivo creador se designa coordinador de commits en el contexto autenticado del grupo. Política inicial: altas/bajas y cambios requieren su aprobación; no se permite alta silenciosa por el directorio.
3. Prepara Add/Commit y Welcome mediante la biblioteca, sin activar todavía el estado nuevo. Resuelve y persiste la aceptación según el procedimiento siguiente. Solo entonces libera Welcome; distribuye cada pieza dentro de sobres HPKE individuales.
4. El receptor valida identidad del invitador y miembros, credenciales, política y material MLS antes de aceptar. El roster se presenta al usuario.
5. Las rutas se distribuyen dentro de eventos autenticados del grupo. Un nuevo dispositivo no descifra mensajes de epochs anteriores por entrar; el historial es otro flujo.

La política y la identidad del coordinador deben quedar ligadas al estado autenticado MLS, por ejemplo mediante una extensión obligatoria de GroupContext soportada y validada por todos los clientes. La API de la biblioteca debe permitir inspeccionar un commit y sus efectos antes de hacerlo durable. Si no permite imponer esa política de forma segura, se bloquea la adopción y se revisa el diseño; no se finge que MLS la impone automáticamente.

### Cambios, orden y particiones

El perfil de prototipo permite un coordinador único por grupo para serializar commits; todavía debe validarse su idoneidad para V1. No se acepta que cualquier miembro produzca commits arbitrarios, ni que los del coordinador lleven algo que no ha decidido él.

**Regla de committer implementada (M2.4).** El coordinador fijo se sustituye por un sucesor determinista, que resuelve la [revisión v0.3 §3.1](REVIEW-v0.3.md#31-coordinador-único-de-commits). La extensión `GroupPolicy` del GroupContext (tipo `0xF000`, versión 2) guarda la hoja del creador a título informativo; la regla que aplica cada miembro es que el committer autorizado es la **hoja más baja que no se sabe revocada**. Un dispositivo solo puede desplazar a las hojas por debajo de la suya retirándolas en el mismo commit, y solo cuando cada una fue revocada por un manifiesto que ese miembro verificó bajo la raíz de esa identidad. La pregunta es sobre el miembro de ese grupo: no cuenta lo que otra conversación diga del mismo identificador de dispositivo con otra identidad. No hay elección ni secuenciación en el relay: perder al creador del grupo ya no obliga a recrearlo. Un miembro que aún no ha visto el manifiesto revocador no aplica el commit del sucesor, que [espera en el relay](#qué-hace-un-cliente-con-cada-sobre) hasta que ese miembro tenga el manifiesto, en vez de fiarse de lo que el propio commit afirme.

**Cambios de un dispositivo revocado implementados.** Lo que un dispositivo cambió antes de su revocación sigue contando, y ni el cambio ni el relay demuestran qué fue antes. Por eso, quien conoce la revocación no aplica ese cambio al recibirlo: [espera en el relay](#qué-hace-un-cliente-con-cada-sobre), y cualquier otro cambio válido de ese epoch, como el que retira el dispositivo, va primero. Decide el siguiente committer autorizado, cuando ha comprobado en esa sincronización la lista de dispositivos de todas las personas de la conversación. Aplica el cambio en dos casos:

- Otro miembro de ese epoch, que no se sabe revocado, escribió o cambió algo después. Quien conoce una revocación pausa el envío mientras esa hoja siga en el grupo, así que ese miembro siguió el cambio sin conocerla. No cuenta la palabra del dispositivo que hizo el cambio, ni la de quienes añadió, ni la de un dispositivo cuya ruta no ha llegado, porque no se puede saber si está revocado.
- Todo lo que hace el cambio es retirar dispositivos que se saben revocados.

Nunca aplica uno que retire a alguien más. Los demás miembros van adonde vaya el siguiente committer: cuando han comprobado esas mismas listas, aplican el cambio si tienen algo que este escribió o cambió después. Esto tiene límites:

- Hasta que el siguiente committer escribe o cambia algo después del cambio, los demás no leen lo que se escribió tras él. Si el siguiente committer conoce la revocación, lo único que puede hacer ahí es retirar el dispositivo, [cuando ya no tiene nada que esperar](#retirada). Si el cambio caduca antes en el relay, los demás no pueden seguir en esa conversación y necesitan otra.
- Si el siguiente committer retira el dispositivo revocado sin haber aplicado su cambio, los demás no leen lo que se escribió después de ese cambio, y quien sí lo aplicó se queda aparte y [recibe el aviso](#qué-hace-un-cliente-con-cada-sobre). Un dispositivo que solo añadió ese cambio no recibe la retirada: se queda en pausa, sin ese aviso, y necesita otra conversación. Por eso es mejor revocar un dispositivo cuando los demás ya han leído los últimos miembros que añadió. Quien sustituye un dispositivo y quiere conservar lo último que hizo debe ejecutar antes `chat sync` en el dispositivo desde el que lo va a revocar, porque desde la revocación ese ya no sigue esos cambios por su cuenta. Un dispositivo perdido debe revocarse cuanto antes.
- Si la hoja del dispositivo revocado ya es de otro cuando llega un cambio antiguo del primero, la conversación dice que se han perdido mensajes, aunque no se haya perdido ninguno.
- Lo que un miembro escribe después de un cambio es una señal de cuándo se hizo, no una prueba. Un miembro de acuerdo con quien tenga el dispositivo revocado puede hacer que el siguiente committer acepte a alguien que añada ese dispositivo, pero no que se retire a nadie.

**Contenido de un cambio implementado.** Un commit añade miembros, los retira o solo renueva las claves de quien lo hace, y lleva dentro sus propias propuestas. Todos los miembros rechazan el que nombra una propuesta enviada antes o lleva una de cualquier otro tipo: actualización, clave precompartida, reinicio, entrada externa, extensiones del contexto del grupo o un tipo propio. Lo hacen sea quien sea el committer, así que la política de un grupo se queda como se creó. Ningún cliente envía una propuesta suelta. La que llega se rechaza y no se guarda con el grupo, porque MLS la incluiría en el siguiente cambio del committer y, hasta entonces, no dejaría escribir a ningún miembro que la tuviera.

**Preparación y aceptación:** generar un Commit no equivale a aceptarlo ni autoriza enviar su Welcome. Persistir el candidato pendiente, seleccionar el commit canónico por epoch y fusionar después; liberar Welcome solo cuando la aceptación esté establecida. Esto es distinto del avance del ratchet al cifrar mensajes de aplicación. [RFC 9420, sección 14](https://www.rfc-editor.org/rfc/rfc9420#section-14).

En nuestro prototipo, el coordinador conserva una selección durable e irrevocable por `(group_id, parent_epoch)` bajo exclusión local y sin clones de su estado. Preparar candidato, registrar selección y activar estado son pasos recuperables; una caída reanuda esa misma selección. La aceptación del relay solo certifica almacenamiento, no validez MLS. Si no puede demostrarse selección única o aparece conflicto, se pausa; no se elige otra rama después de usar sus claves. La atomicidad específica depende del provider y debe probarse.

Se conserva un registro local acotado de commits y checkpoints autenticados para dispositivos offline. El servidor no los identifica como control de grupo. Las aplicaciones se ordenan por estado de MLS y secuencia local de recepción; no se ofrece un orden total global de mensajes ni resolución de estado tipo Matrix.

Un commit repetido válido se deduplica. Un mensaje de epoch futuro espera en el relay, [dentro de unos límites](#qué-hace-un-cliente-con-cada-sobre), hasta obtener los commits faltantes. Si faltan definitivamente, se requiere reingreso con claves nuevas; jamás saltar epochs inventando estado. Los mensajes de epochs antiguos solo se aceptan dentro de la ventana explícita de secretos retenidos y según la política de revocación.

Dos commits incompatibles para el mismo padre disparan `fork_suspected`: detener envíos, conservar evidencia y verificar con participantes. El prototipo todavía no hace todo eso: rechaza lo que llega de la otra rama y [la conversación dice que se han perdido mensajes](#qué-hace-un-cliente-con-cada-sobre), pero sigue enviando. El coordinador no puede deshacer un commit ya usado para enviar mensajes haciendo rollback local. La pérdida del coordinador deja enviar aplicaciones en un estado válido, pero bloquea cambios de membresía; la recuperación del perfil inicial consiste en crear un grupo nuevo con participantes reverificados y mantener el anterior como archivo. No hay elección automática. Esta limitación debe ser visible en UI.

**Retirada del coordinador:** MLS exige que un miembro restante retire a quien abandona. Como el perfil restringe quién puede hacer commits, no resuelve la baja del propio coordinador dentro del mismo grupo. La decisión conservadora del prototipo es crear un grupo nuevo sin ese dispositivo, reverificar participantes y archivar el anterior; un coordinador revocado nunca autoriza su propia recuperación. Un traspaso de rol cooperativo requiere diseño y pruebas separados. [RFC 9750, sección 6.1](https://www.rfc-editor.org/rfc/rfc9750#section-6.1).

**Reingreso:** V1 no acepta external commits ni reingresos automáticos usando únicamente GroupInfo entregado por el relay. Se usa Add/Welcome autorizado o grupo nuevo verificado. El RFC advierte del riesgo de recuperar contra estado obsoleto del servidor; esa operación podría reintroducir miembros comprometidos. [RFC 9750, sección 5.3](https://www.rfc-editor.org/rfc/rfc9750#section-5.3).

## 6. Entrega durable y reintentos

```mermaid
sequenceDiagram
  participant A as Core A
  participant L as Base local A
  participant R as Relay Go
  participant B as Core B
  A->>L: Transacción: evento + nuevo estado MLS + ciphertext/outbox
  L-->>A: Commit durable
  A->>R: Sobre individual + capability + delivery_id
  R->>R: Insertar cola en SQLite y commit
  R-->>A: Aceptado por relay, caducidad efectiva
  B->>R: Fetch desde cursor
  R-->>B: Sobres pendientes
  B->>B: Validar y persistir estado/evento/deduplicación
  B->>R: ACK de IDs concretos
  B-->>A: Recibo E2EE por flujo normal de entrega
```

El fan-out incluye los otros dispositivos de la persona remitente, además de los dispositivos de los demás miembros. El dispositivo emisor conserva su propio evento desde la transacción de envío; no intenta descifrar su propio mensaje MLS como si fuera otro receptor. Las rutas y el roster usados pertenecen al estado autenticado conocido, y una ruta ausente queda como entrega pendiente visible.

La semántica de transporte es **al menos una vez**. El resultado visible debe ser idempotente gracias a persistencia y deduplicación. No se promete exactly-once distribuido.

- Un retry de `(mailbox_id, delivery_id)` con los mismos bytes devuelve la aceptación existente; con cuerpo distinto da conflicto.
- Los reintentos de red reutilizan el sobre persistido. Si hay que recifrar para un nuevo epoch tras una recuperación explícita, se crea un nuevo evento que referencia al anterior y mantiene visible el posible resultado incierto.
- El ACK de mailbox solo significa que el receptor asumió custodia durable, o que el sobre no le sirve. La UI no lo equipara con lectura. Un sobre que todavía espera algo no se confirma ni se guarda en el perfil: sigue en el relay hasta que se pueda leer o caduque.
- El realm envía un frame `mailbox_wakeup` por el canal para anunciar disponibilidad; fetch permite recuperar avisos perdidos. Cada sincronización empieza por el principio de la cola, donde solo está lo que no se confirmó, así que también lee lo que devuelve un relay restaurado desde una copia. El cursor es la posición dentro de una sincronización, no una prueba de orden del grupo.
- No se reenvía contenido eliminado por el usuario sin una política explícita. TTL y falta de ACK dejan un estado expirado/desconocido, no «entregado».

### Qué hace el remitente con cada respuesta

Cada mailbox va por su cuenta: lo que ocurre con uno no deja a los demás sin sus sobres ni impide a este dispositivo leer su propio correo.

| Respuesta del relay | Resultado |
|---|---|
| Aceptado | El remitente registra la caducidad efectiva y sigue con el sobre siguiente |
| 403, capability de escritura rechazada | Prueba las demás capabilities que sus conversaciones dan para ese mailbox. Si se rechazan todas, el sobre queda `undeliverable` |
| 409, otro cuerpo con ese ID de entrega; 410, ya no existe; 413, demasiado grande | El sobre queda `undeliverable`, porque el mismo recibiría la misma respuesta. El siguiente continúa |
| 429, mailbox lleno; cualquier otro error, como 500 | El sobre espera, y también los siguientes para ese mailbox: ninguno puede llegar antes que el cambio de grupo que necesita. La sincronización siguiente lo vuelve a intentar, en el mismo orden |
| Ninguna: no se conoce una ruta para ese mailbox | Esperan del mismo modo, hasta que llegue una ruta |
| Ninguna: el remitente sabe que el dispositivo de ese mailbox fue revocado | No se pregunta al relay, lo sepa él también o no. El sobre queda `undeliverable` |
| 401, no es miembro; conexión perdida | No se pide nada más por esa conexión y todo sigue en la cola |

La aplicación dice de quién es el mailbox lleno, una vez por operación: su dispositivo ha dejado de leer su correo. Si es otro dispositivo de la misma persona, dice también dónde revocarlo.

El relay también puede rechazar las otras partes de una sincronización: publicar una revocación, dar las listas de dispositivos o conservar key packages. La sincronización dice cuál, sigue hasta leer el mailbox, y la siguiente lo vuelve a intentar. Sin las listas de dispositivos, un cambio de grupo que este dispositivo no se explica las espera, y no se retira un dispositivo revocado cuya lista falta. Una lista anterior a la conocida o que la contradice cuenta como respuesta y no cambia nada. Cuando este dispositivo conoce otro nuevo mientras lee el mailbox, pide en la misma sincronización la lista de la identidad a la que pertenece: antes de aplicar el siguiente cambio de esa conversación o, si no hay ninguno, cuando ha leído el mailbox. Después vuelve a intentar lo que espera y lee lo que ha llegado mientras tanto, hasta que no haya nada nuevo. Lo hace como mucho 16 veces, y deja el resto para la siguiente sincronización. Solo pregunta por sí mismo y por quien tiene un dispositivo en una conversación que puede usar y que no se rechazó. Una ruta sola no mete a nadie en una conversación.

### Qué hace un cliente con cada sobre

Un sobre se aplica, se rechaza o queda en espera, y ninguna de las tres cosas impide leer el siguiente. Un sobre rechazado se registra y se confirma, así que el relay lo borra. Uno en espera sigue en el relay, y cada sincronización lo intenta de nuevo.

| Sobre | Resultado |
|---|---|
| Mensaje, cambio de grupo, invitación, lista de rutas o lista de dispositivos válidos | Se aplica |
| ID de entrega ya registrado | Se confirma otra vez, sin más efecto |
| Lista de dispositivos ya sustituida; tipo de evento desconocido; mensaje de una conversación rechazada | Se lee, sin efecto, salvo que esa lista puede decir que [un dispositivo ya se puede retirar](#retirada) |
| Sobre que no se abre o que contiene algo que no es un mensaje MLS; contenido ilegible | Se rechaza |
| Firma inválida; mensaje que MLS no puede procesar; clave ya usada; mensaje de este mismo dispositivo; epoch cuyas claves ya no se conservan | Se rechaza |
| Invitación cuya clave de un solo uso ya no tiene este dispositivo, a una conversación en la que ya está, o con un identificador que no mide 32 bytes; mensaje de una conversación desconocida con un identificador así | Se rechaza; la conversación que ya tiene no cambia |
| Lista de dispositivos con el número de otra, que no sigue a la última o que no firmó su identidad | Se rechaza |
| Mensaje que se salta más de 1.024 mensajes del mismo dispositivo | Se rechaza, y la conversación dice una vez por epoch que se han perdido mensajes |
| Mensaje de un epoch cuyas claves se conservan, o cambio de grupo del actual, hecho con otras claves; cambio de grupo de un epoch ya pasado que este dispositivo debería haber seguido en lugar del que siguió | Se rechaza, y la conversación dice una vez por epoch que se han perdido mensajes: parte del grupo siguió por otra rama |
| Propuesta suelta; cambio de grupo que nombra una o que lleva [algo más que miembros que añadir o retirar](#cambios-orden-y-particiones) | Se rechaza |
| Cualquier otro cambio de grupo que la política del grupo no permite, incluido el que se salta a este mismo dispositivo | Se rechaza si en esta sincronización el relay respondió con la lista de dispositivos de todas las personas de la conversación; si no, espera, porque puede faltar una revocación |
| Cambio de grupo de un dispositivo que tiene por debajo la hoja de otro dispositivo que no se sabe revocado | Espera la lista de dispositivos que revoca a ese otro |
| Cambio de grupo de un dispositivo que se sabe revocado | Espera hasta que se sepa [si todavía cuenta](#cambios-orden-y-particiones) o hasta que se aplique otro cambio de ese epoch |
| Mensaje de un epoch posterior | Espera los cambios de grupo anteriores |
| Mensaje de una conversación desconocida | Espera su invitación |
| Lista de dispositivos de una identidad desconocida | Espera la ruta de uno de sus dispositivos |
| Cualquiera de una conversación cuyo estado guardado no puede usar este dispositivo | Espera, y las demás conversaciones siguen |
| Cualquiera, si este dispositivo no puede leer o escribir en su propio almacén | La sincronización termina con ese error y el sobre no se confirma |

Cuando se aplica algo que un sobre estaba esperando, ese sobre entra en el acto, antes que el siguiente de la cola y empezando por el más antiguo, para que el historial conserve el orden de la cola.

Quien conoce una ruta puede enviarle sobres inservibles, así que rechazarlos no avisa a nadie: la aplicación solo los cuenta. Lo que espera tiene estos límites:

| Ámbito | Límite |
|---|---|
| Cada conversación del perfil | 500 sobres o 16 MiB |
| De ellos, los que esperan una ruta o una lista de dispositivos, o son cambios de un dispositivo revocado, que cada sincronización vuelve a abrir | 64 sobres |
| Cada conversación desconocida | 64 sobres |
| Todas las conversaciones desconocidas juntas | 128 sobres |
| Todo el buzón | 800 sobres o 64 MiB |

Al superar un límite se rechaza el sobre más antiguo de la conversación que más ocupa en ese ámbito, para que ninguna pierda sobres por culpa de otra que ocupa más. Los 64 cambios de grupo más antiguos de cada conversación del perfil se rechazan solo cuando esa conversación no tiene otra cosa en espera, porque sin uno de ellos este dispositivo no puede seguir en el grupo. Si el sobre rechazado es de una conversación del perfil, la conversación dice que se han perdido mensajes.

El aviso de mensajes perdidos solo nombra a quien los escribió cuando es un mensaje del epoch actual que se salta demasiados, y solo si se sabe que todos los demás dispositivos de la conversación son de una misma persona.

### Catálogo de frames del canal

Todas las operaciones son frames CBOR con `frame_id` dentro del canal Noise; el realm responde con un frame de resultado correlacionado. No existen rutas HTTP: la única URL es la del WebSocket de cada endpoint. Los mensajes Noise tienen un máximo de 65 535 bytes; los frames mayores, como sobres y trozos de blob, se fragmentan con un límite acotado de reensamblado.

| Frame | Autorización | Resultado/invariante |
|---|---|---|
| `invite_redeem` | Invitación + firmas de posesión | Consumo único y alta atómica |
| `endpoint_list_get` | Canal establecido | Lista firmada vigente; el cliente valida secuencia y firma |
| `device_credential_put` | Canal + firma raíz | Nunca reemplaza otra raíz ni resucita credencial retirada |
| `manifest_put` | Canal + firma raíz | Secuencia creciente en servidor honesto; validación final cliente |
| `key_packages_publish` | Canal del dispositivo | Lote acotado asociado a ese dispositivo |
| `key_packages_claim` | Miembro autorizado | Consumo atómico; paquete aún no equivale a identidad confiable |
| `credential_get` | Miembro autorizado | Credencial firmada que una identidad registró con un hash, o vacío; el cliente la verifica bajo la raíz que conoce |
| `mailbox_create` | Canal del dispositivo | Mailbox y capabilities separadas |
| `envelope_put` | Canal + capability de escritura | Commit durable, idempotencia y cuota |
| `envelope_fetch` | Propietario + capability de lectura | Página acotada en número y en bytes, cursor opaco; la cola está leída cuando una página llega vacía |
| `envelope_ack` | Propietario + capability de lectura | ACK idempotente sobre IDs concretos |
| `blob_upload_begin` / `blob_chunk` / `blob_commit` | Canal + cuota | Carga staging fragmentada con límites y confirmación explícita |
| `blob_fetch` | Capability de lectura de blob | Bytes cifrados de objeto completo, fragmentados |
| `watch_key_set` | Canal del dispositivo | Registra, sustituye o retira la clave de vigilancia del dispositivo ([ADR-014](adr/ADR-014-relay-activity-notices.md)) |
| `mailbox_watch` | Canal del dispositivo o sesión de vigilancia | Suscribe al dispositivo a los avisos de actividad; `Ack` |
| `mailbox_wakeup` (servidor → cliente) | Canal del receptor | Aviso de actividad, no fuente de verdad; id 0, rellenado |
| `admin_*` | Endpoint `admin` + credencial administrativa | Rechazado en cualquier otro endpoint |

Faltan por congelar los frames de rotación/revocación, manifiestos completos y cierre ordenado del canal. Se describen sus obligaciones, no una API implementada. Errores esperados: versión no soportada, no autorizado, conflicto de idempotencia, cuota, expiración y reintento por saturación; sin incluir capabilities o ciphertext en el texto de error.

## 7. Adjuntos

El cliente genera una FileKey aleatoria por archivo. V1 propone cifrado AEAD del archivo completo mediante biblioteca revisada y límite de 25 MiB; chunking/resume criptográfico se aplaza. No se improvisan nonces por índice de chunk. Si se adopta un formato streaming, requerirá especificación y revisión separadas.

Tras cifrar, sube bytes a staging; el servidor confirma el objeto solo cuando su longitud y persistencia son consistentes. Un rename atómico y la transición de DB necesitan orden durable y reconciliación de huérfanos tras crash: no hay transacción automática entre SQLite y filesystem.

El descriptor E2EE contiene versión del formato, suite, blob ID, capability de lectura, FileKey, nonce/parámetros requeridos, hash del ciphertext, tamaños, nombre y MIME originales. El receptor verifica límites, hash y autenticación antes de abrir o generar previews; hash sin MAC/AEAD no es suficiente. Nunca autoejecuta contenido descargado.

El relay puede conocer tamaño cifrado y horarios de acceso. No se deduplica por hash de plaintext. Un blob expirado no se recupera a partir del mensaje; solo desde un cliente o archivo que lo conserve.

**Reanudación implementada (M3.3).** `blob_resume` informa de cuánto tiene el realm de un blob en staging, solo a su propietario. El cliente conserva el identificador de blob, la FileKey y el nonce, así que una subida reanudada vuelve a cifrar exactamente el mismo ciphertext y continúa en ese offset; el realm sigue negándose a sobrescribir bytes que ya tiene. Quien descarga acumula el ciphertext en un fichero parcial junto al destino y escribe el fichero final solo cuando el ciphertext completo supera su hash y su etiqueta AEAD.

**Aviso de notificación implementado (M3.4).** Un dispositivo puede registrar un único endpoint http(s), al que el realm da un toque con un marcador fijo cuando su mailbox pasa de vacía a tener algo: sin remitente, sin tamaño, sin conversación, sin identificadores, sin añadir nada a la URL, sin reintentos y solo en esa transición, de modo que el endpoint tampoco puede contar mensajes. Es opcional; sin nada configurado no se envía nada ni se guarda nada. El realm no aprende nada nuevo, y el endpoint aprende que le dieron un toque y cuándo. La [ADR-014](adr/ADR-014-relay-activity-notices.md) sustituye este aviso por `mailbox_wakeup` dentro del canal y lo retira cuando los clientes dejen de usarlo.

**Avisos de actividad implementados (ADR-014, parte del protocolo).** Una sesión de miembro registra una clave de vigilancia con `WatchKeySet { key }` (32 bytes; una clave vacía la retira). La clave no puede ser una clave de transporte ni la clave de vigilancia de otro dispositivo, y se olvida cuando se revoca la última credencial activa del dispositivo. Todo lo suyo se identifica por identidad y dispositivo a la vez, y el realm rechaza una credencial cuyo id de dispositivo ya pertenece a otra identidad, porque ese id solo lo firma su propia raíz. Al suscribirse se vuelven a comprobar la clave y la credencial, y también antes de cada aviso. Una sesión Noise cuya clave estática es una clave de vigilancia registrada es una sesión de vigilancia: puede enviar `Ping`, `EndpointListGet` y `MailboxWatch`, y cualquier otro frame se rechaza (403). `MailboxWatch` suscribe al dispositivo de la sesión y se responde con `Ack`; después el relay envía `MailboxWakeup`, un frame sin campos con id 0, cuando un buzón de ese dispositivo tiene correo que todavía no se le ha entregado (correo nuevo después de haberlo leído todo, o más esperando cuando confirma una página), y en el momento si ya hay correo esperando. Cada dispositivo tiene una suscripción por tipo de sesión, de miembro y de vigilancia, y las dos reciben el aviso: una nueva sustituye a la anterior de su tipo, y una sesión de vigilancia sustituida se cierra, igual que la de un dispositivo revocado. Cada frame de una sesión de vigilancia y cada aviso se rellena hasta 256 bytes con un campo `pad` de primer nivel que los decodificadores ignoran. Una sesión de miembro también puede suscribirse y conserva todos sus demás frames. Una sesión suscrita puede estar en silencio durante `-watch-idle` (diez minutos por defecto). `arveil watch` recorre el camino desde la línea de órdenes. El servicio de Android y la suscripción de macOS son incrementos aparte.

## 8. Añadir, retirar y recuperar dispositivos

### Incorporación con dispositivo superviviente

El nuevo dispositivo genera sus claves y muestra un QR de vinculación con material efímero, nonce y caducidad. El dispositivo de administración escanea y verifica el transcript; establece un canal autenticado mediante un protocolo existente y revisado. La selección concreta del protocolo queda abierta y bloquea la implementación de pairing de producción.

El usuario desbloquea la raíz para firmar la nueva credencial y el siguiente manifiesto, sin transmitir la raíz al nuevo dispositivo. Se registran las claves públicas. Cada grupo acepta un Add explícito; el nuevo dispositivo recibe claves de epochs nuevos, no un clon del estado del anterior. Un dispositivo ordinario sin raíz puede transferir historial a un dispositivo ya autorizado, pero no firmar su alta.

**Vinculación implementada (M2.1, M2.2).** Hasta que exista el protocolo de pairing de la fase 3, el transcript se sustituye por dos cadenas que el usuario copia por un canal en el que ya confía. `device request` imprime `arveil-link-request:v0:<device id>:<clave mls>:<clave noise>:<clave hpke>` y conserva cada mitad privada en el dispositivo nuevo. `device authorize`, en el dispositivo con la raíz, firma una credencial para exactamente esas claves y el manifiesto N+1 que la lista como activa, publica ambos en el realm e imprime `arveil-link-grant:v0:<CBOR en hex {credential, manifest, root_public}>`; no viaja material privado. `device link` acepta la concesión solo si la credencial nombra sus propias claves, verifica bajo la raíz de la concesión y el manifiesto la lista activa. El realm registra una credencial solo cuando el manifiesto más reciente que guarda ya la lista, y registra el alta en su log: un dispositivo nuevo nunca es silencioso.

**Emparejamiento implementado (M3.1).** La concesión copiada se sustituye por un canal vivo. El realm intermedia una cita que no puede leer: `pair_begin` devuelve un `pair_id` aleatorio con una capability al portador y una caducidad; `pair_put` y `pair_get` mueven tres ranuras de escritura única de hasta 8 KiB, durante diez minutos, con un límite de citas abiertas a la vez. Esos límites existen porque una sesión que aún no es miembro puede abrir una: es la única superficie de escritura no autenticada del protocolo.

El dispositivo nuevo imprime `arveil-pair:v1:<realm>:<pair_id>:<capability>:<clave estática>`, el código que el usuario lleva a la otra pantalla. El dispositivo de administración es el iniciador Noise `IK`, así que el propio código autentica la clave del respondedor; el dispositivo nuevo contesta con sus cuatro claves públicas dentro del mensaje 2, y el de administración se niega a firmar una clave de transporte distinta de aquella con la que acaba de negociar. Ambos derivan ocho dígitos del hash del handshake como `SHA-256("arveil/pair-sas/v1" || h) mod 10^8`. Ese número no es un secreto ni una contraseña: el dispositivo nuevo guarda la concesión pendiente y la aplica solo cuando el usuario confirma que las dos pantallas coinciden, de modo que cualquier intermediario es visible antes de que importe.

**Vinculación por enlace implementada (ADR-012 §3).** Los papeles se invierten. El dispositivo que tiene la raíz abre la cita desde su sesión de miembro, genera una clave X25519 de un solo uso y muestra una tarjeta `link` (realm, `pair_id`, capability, esa clave y la caducidad de la cita) como código QR o enlace. El dispositivo nuevo la lee y es el iniciador Noise `IK` hacia la clave de un solo uso con su propia clave de transporte; el mensaje 1 lleva `LinkHello { keys, description }`, sus cuatro claves públicas y una autodescripción que se muestra pero nunca se cree. El dispositivo con la raíz rechaza claves cuya clave de transporte no sea la estática del handshake, responde el mensaje 2, y los dos muestran los mismos ocho dígitos. En ese momento no se firma nada: solo cuando la persona confirma en el dispositivo con la raíz («¿Vincular Pixel 8?») este firma la credencial y el manifiesto N+1, los publica y sella `LinkAnswer::Granted(grant)` en la última ranura; un rechazo sella `LinkAnswer::Declined`, así que el dispositivo nuevo deja de esperar enseguida. Un dispositivo nuevo que leyó la tarjeta con su cámara aplica la concesión al llegar, porque la clave a la que respondió se autenticó a la vista y `IK` la vincula; uno que recibió la tarjeta por otra app también pide a la persona que confirme el número. El realm no puede responder por su cuenta, porque la clave de un solo uso nunca le llega. Quien responda primero a una tarjeta fotografiada se queda la ranura de escritura única: el dispositivo real falla de forma visible («otro dispositivo ya respondió a este código») y el dispositivo con la raíz muestra un dispositivo que la persona rechaza. La misma confirmación protege ahora el flujo anterior: responder a un código `arveil-pair:v1` muestra el número, y la credencial solo se firma cuando la persona lo confirma.

Las rutas llevan el dispositivo: `arveil-route:v1:<identity id>:<device id>:<hash de credencial>:<clave raíz>:<mailbox>:<capability de escritura>:<clave hpke>`, y el identity id debe derivar de la clave raíz que la ruta nombra. Una ruta con una clave HPKE que no sirve para sellar un sobre no es válida. Una hoja MLS, una mailbox y una ruta por dispositivo; un mensaje se abanica a todos los dispositivos de todos los miembros, incluidos los propios, y a nadie más. De las rutas que trae un evento `roster`, un cliente guarda solo las de los dispositivos que son miembros cuando lo aplica. Si varias dan una capability de escritura distinta para la misma mailbox, prueba primero las de los miembros actuales y, entre ellas, deja para el final las de una conversación que espera respuesta.

### Retirada

1. La raíz firma un manifiesto nuevo que revoca la credencial.
2. Se publica a contactos y grupos por rutas autenticadas; se cierran sesiones y se invalidan mailboxes/capabilities afectadas en servidor honesto.
3. Cada grupo procesa Remove de todas las leaves afectadas y un commit válido. Quien conoce la revocación pausa envío hasta ello.
4. Se rotan rutas/capabilities compartidas que el dispositivo pudo conocer. Esto limita abuso del transporte, no borra secretos ya copiados.

**Retirada implementada (M2.3).** `device revoke` firma el manifiesto N+1 sin ese dispositivo, lo guarda y lo publica antes de tocar ninguna conversación, para que ninguna impida que el relay rechace el dispositivo. Después sigue como cualquier otra sincronización, sin descargar archivos: envía lo que estaba pendiente, lee el mailbox y envía el manifiesto como evento `manifest` dentro de cada conversación que no se haya rechazado. El relay marca la credencial como revocada y revoca todas las capabilities de las mailboxes que ese dispositivo poseía, de modo que su handshake y su mailbox dejan de funcionar de inmediato. Los miembros aceptan un manifiesto solo bajo la raíz que ya tenían guardada para esa identidad y solo si avanza la secuencia conocida; `chat sync` además pide al realm el manifiesto más reciente de cada identidad con un dispositivo en alguna conversación, así que un grupo que aún no lo ha transportado y un realm que oculta versiones se descubren mutuamente. Primero se pregunta al realm, así que una conversación puede traer un manifiesto anterior al que ya se conoce: una vez verificada su firma, se da por leído y no cambia ninguna marca, y lo que viene detrás se procesa. Si es el realm quien ofrece uno anterior, no se aplica y `chat sync` lo dice. Un manifiesto decide solo sobre los dispositivos de la identidad que lo firma, en todas las conversaciones donde estén; el mismo hash de credencial o identificador de dispositivo con otra identidad no cambia. En un contacto, una credencial marcada que el último manifiesto conocido no daba por activa conserva la marca aunque uno posterior sí lo haga; cualquier otra que el manifiesto dé por activa no la tiene, también al leer de nuevo un manifiesto ya conocido. En los dispositivos propios, lo que revocó cualquier manifiesto guardado sigue revocado. Un dispositivo revocado no recibe nada más, y los miembros que no son el committer pausan el envío, con motivo visible, hasta que haya un epoch sin esa hoja. Los sobres ya encolados a una mailbox rechazada quedan como `undeliverable`: ni se reintentan ni se muestran como entregados.

**Commit de una retirada implementado.** El committer autorizado retira la hoja al final de una sincronización que ha leído todo el mailbox, porque un cambio hecho sobre otro sin leer dividiría la conversación. Quien aparece revocado en una lista de dispositivos también puede haber cambiado la conversación justo antes, así que la sincronización lee hasta que una página llega vacía después de la última lista que pidió, y la retirada no usa ninguna posterior. Si es de la misma persona que el dispositivo revocado, su sincronización lo hace sola, sea o no el dispositivo que firmó la revocación. Si es de otra persona, esta lo hace con `chat remove`, que antes lee el mailbox.

- Un solo commit retira todos los dispositivos que se saben revocados en esa conversación, sean de quien sean, porque la regla del committer no acepta uno que deje por debajo una hoja revocada. Solo retira los de las identidades cuya lista se ha comprobado en esa sincronización. Si no se ha podido comprobar la lista de uno con la hoja por debajo de la del committer, no se retira nada. `chat remove` no necesita la lista de la persona que tiene el dispositivo que nombra, y retira ese y los demás de la misma persona que se saben revocados; el resto de esta regla también vale para él. En una conversación rechazada, por la que una sincronización no pregunta, pide las listas él mismo.
- Las rutas de los miembros van antes del commit, en un evento `roster`. Quien entró sin recibirlas no sabe de quién es ese dispositivo y rechazaría el commit.
- Una conversación que no se puede usar o cambiar no detiene las demás. La sincronización dice cuál ha quedado pendiente, y la siguiente lo intenta de nuevo.

La retirada espera mientras este dispositivo tenga un cambio del revocado que nadie ha confirmado pero que [todavía podría contar](#cambios-orden-y-particiones). Para saber si cuenta necesita las listas de dispositivos de todas las personas de la conversación, haya firmado quien haya firmado la revocación; si alguna no se ha podido comprobar, la sincronización dice que la conversación ha quedado pendiente. Con ellas, un dispositivo que no firmó la revocación espera además al que sí lo hizo, que envía la lista a la conversación. Si ese dispositivo había seguido el cambio, la propia lista lo confirma; si no, el revocado se retira en cuanto llega la lista; y si sigue el cambio más tarde, envía otra vez la lista desde ahí. La lista vale aunque haya otra más nueva, siempre que revoque ese dispositivo, y no vale si la repite otra persona. Que ha llegado se guarda en el perfil, así que puede llegar antes que el cambio o en una sincronización que se corta. La espera también termina cuando otro miembro confirma el cambio o cuando caduca en el relay, y `chat sync` dice que continúa. Por eso, si el dispositivo que firmó la revocación no está en esa conversación, puede durar lo que el relay conserva ese sobre, hasta 30 días. `chat remove` no espera a ese dispositivo, pero sí necesita las listas mientras haya un cambio así esperando.

**Recuperación implementada (M2.5).** Con todos los dispositivos perdidos, el kit de identidad es la autoridad. Un cliente limpio restaura la raíz, firma una credencial para su nuevo dispositivo y un manifiesto que revoca todas las credenciales que la cadena listaba, y envía `recover_identity { credential, manifest }` en una sesión provisional: la única forma de hacerse miembro sin invitación. El realm comprueba que la credencial vincula la clave Noise de esa sesión, que la raíz es la que guardó para la identidad y que el manifiesto avanza la cadena que tiene; nunca retrocede. La respuesta lleva la secuencia que el realm tenía **antes** de la llamada, de modo que un realm restaurado desde una copia anterior se le comunica al dispositivo que recupera (invariante I-08) en lugar de darse por bueno. Un kit más antiguo que el realm se rechaza con la misma honestidad: la continuidad exige entonces un dispositivo superviviente o un contacto.

Revocar en el directorio no sustituye al paso MLS. Un dispositivo aislado que aún no conoce la revocación no dispone de una frescura global garantizada.

### Pérdida total o rollback del cliente

El kit permite descifrar la raíz en un cliente limpio con un secreto de recuperación de alta entropía. Se generan claves e ID de dispositivo nuevos. Se contrastan los manifiestos más recientes con dispositivos/contactos supervivientes; si el servidor oculta versiones y no hay fuente confiable, la recuperación de continuidad requiere verificación externa, no sobrescribir el directorio con una versión adivinada.

Se revocan dispositivos perdidos, se publica el nuevo estado y se solicita reingreso o grupo nuevo. No se restauran secretos de envío MLS activos desde un snapshot antiguo: podría reutilizar generaciones o ignorar revocaciones. El archivo de historial se importa como registros históricos separados y no como autoridad del estado actual.

## 9. Transferencia y archivo de historial

Dos dispositivos ya autorizados acuerdan un canal autenticado efímero y verifican el destinatario. El usuario selecciona conversaciones, periodo y archivos; el origen produce un manifiesto y registros cifrados. El destino verifica integridad, origen y duplicados antes de importar. Los recibos históricos no se presentan como eventos nuevos ni se reenvían a otros miembros.

Un backup de historial es un archivo versionado y autenticado, cifrado con secreto aleatorio propio; se guarda fuera del único servidor/dispositivo si se busca recuperación ante desastre. El formato de archivo y biblioteca se seleccionarán antes de implementar. Contraseñas elegidas por humanos no sustituyen por defecto a claves de alta entropía; si se permiten exigirán KDF y parámetros revisados.

El kit de identidad y el backup de historial tienen claves separadas y no contienen material MLS activo ni claves privadas de dispositivos de mensajería. Una copia de la raíz conserva facultad de autorizar: sus riesgos se explican al usuario. La disponibilidad de backups en el realm es opcional y no convierte al operador en autoridad de recuperación.

**Formato implementado (M2.5).** Ambos ficheros son `age` con destinatario X25519, como recomendaba la [revisión v0.3](REVIEW-v0.3.md); el secreto que se entrega al usuario es la propia identidad age, de alta entropía por construcción, así que no interviene ningún KDF de contraseña. El kit contiene `{version, root_seed, identity_id, manifest_sequence, latest_manifest, exported_at}` y el archivo `{version, identity_id, exported_at, records[]}`, siendo cada registro `{group_id, event_id, kind, body, created_at, file_name, file}` en CBOR determinista. Los registros importados van a su propia tabla: se muestran como historial archivado, no se reenvían, no se convierten en eventos nuevos y no restauran ningún epoch (invariante I-07). Volver a importar el mismo archivo no cambia nada.

**Almacenamiento implementado (M2.6).** La base de datos del cliente se abre con SQLCipher y una clave cruda de 32 bytes, que cubre la identidad y la semilla raíz, las tablas del proveedor MLS, el outbox, el inbox, los eventos y el WAL. Una contraseña elegida por una persona se rechaza en vez de estirarse. Sin clave el fichero es SQLite en claro y el cliente lo dice.

## 10. Gates antes de declarar v1

Fijar esquemas y límites, suites y providers, patrón y suite Noise del canal, formato de fragmentación de frames, transcript de bootstrap/pairing, extensión de política MLS, perfil AEAD de archivos/archives, retención de epochs y comportamiento de revocación. Verificar los criterios de aceptación de [ADR-008](adr/ADR-008-carrier-independent-transport.md#criterios-de-aceptación) con al menos un carrier que termine TLS. Crear vectores entre clientes y corpus adversarial. Verificar pérdida de red en cada paso de alta, commit, entrega, ACK, blob y recuperación. La revisión debe abarcar las capas de aplicación y sus metadatos además de MLS.

Referencias primarias y alcance de revisión: [README](README.md#referencias-y-trazabilidad).

## Frames de invitación personal (implementados, 1 de octubre de 2026)

[INVITATIONS.md](INVITATIONS.md#contrato-de-protocolo) fija variantes CBOR,
campos, límites y errores de `InvitePolicyGet`, `InviteCreate`, `InviteList`,
`InviteGet`, `InviteRevoke`, `InviteAccept`, `KeyPackagesClaimOnce` y respuestas.
Usan canales normales de miembro autenticado y rol owner vigente, no la
credencial/endpoint administrativo independiente propuesto. Join v2 es explícito;
v1 e `InviteRedeem` mantienen compatibilidad.
