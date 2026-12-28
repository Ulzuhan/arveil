import 'dart:convert';

import 'package:arveil/src/conversations_page.dart';
import 'package:arveil/src/design/design.dart';
import 'package:arveil/src/devices_page.dart';
import 'package:arveil/src/rust/api/profile.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

import 'chat_list_test.dart' show ListProfile, chatWith, peer;
import 'navigation_test.dart' show desktop, openHome, phone;
import 'widget_test.dart' show destination, full, relay, synced;

final now = DateTime.now();
int seconds(DateTime at) => at.millisecondsSinceEpoch ~/ 1000;

HistoryEventView message(
  String id,
  DateTime at, {
  bool own = false,
  String? author,
  List<String> delivery = const [],
  NoticeView? notice,
  String? text,
}) => HistoryEventView(
  cursor: at.millisecondsSinceEpoch,
  eventId: id,
  kind: notice != null
      ? 'devices-changed'
      : own
      ? 'sent'
      : 'received',
  body: notice != null ? Uint8List(0) : utf8.encode(text ?? 'text $id'),
  delivery: delivery,
  createdAt: seconds(at),
  senderIdentity: own ? null : author,
  senderLabel: author,
  own: own,
  notice: notice,
);

List<String> shape(List<HistoryItem> items) => [
  for (final item in items)
    switch (item) {
      DayItem() => 'day',
      EventItem(:final event, :final position) =>
        '${event.eventId}:${position.name}',
    },
];

class HistoryProfile extends ListProfile {
  HistoryProfile(super.rows, this.events);
  final List<HistoryEventView> events;
  @override
  Future<HistoryPageView> historyPage({
    required String groupId,
    int? before,
    required int limit,
  }) async => HistoryPageView(events: events, next: null);
}

/// Another device of this person collects nothing until it is revoked.
class AbandonedProfile extends HistoryProfile {
  AbandonedProfile(super.rows, super.events, {bool administrator = true}) {
    state = SetupView(
      stage: SetupStage.ready,
      administrator: administrator,
      recoveryWarning: false,
      kitStale: false,
      kitSavedAt: 1790000000,
      bootstrap: relay,
    );
    // Once for each conversation where it is.
    final blocked = [full('g', 'me', own: true), full('h', 'me', own: true)];
    syncResult = synced(blocked: blocked);
  }
  bool revoked = false;

  @override
  Future<DeviceInventoryView> devices() async => DeviceInventoryView(
    administrator: state.administrator,
    manifestSequence: BigInt.two,
    unknownActive: 0,
    unknownRevoked: 0,
    devices: [
      ManagedDeviceView(
        deviceId: 'other-device',
        current: false,
        revoked: revoked,
      ),
    ],
  );

  @override
  Future<void> revokeDevice({
    required String bootstrap,
    required String deviceId,
  }) async {
    revoked = true;
    syncResult = synced();
  }
}

final group = chatWith('g', [peer('lucia', 'Lucía'), peer('pablo', 'Pablo')]);

Future<void> openChat(
  WidgetTester tester,
  Size size,
  List<HistoryEventView> history,
) async {
  await openHome(tester, size, profile: HistoryProfile([group], history));
  await tester.tap(find.byKey(const Key('conversation-g')));
  await tester.pumpAndSettle();
}

void main() {
  test('runs join one author a few minutes apart; days and notices split', () {
    final day = DateTime(2026, 9, 24, 10);
    final items = historyItems([
      message('a1', day, author: 'lucia'),
      message('a2', day.add(const Duration(minutes: 2)), author: 'lucia'),
      message('a3', day.add(const Duration(minutes: 4)), author: 'lucia'),
      message('b1', day.add(const Duration(minutes: 5)), author: 'pablo'),
      message(
        'n',
        day.add(const Duration(minutes: 6)),
        author: 'pablo',
        notice: const NoticeView.devicesChanged(added: 1, removed: 0),
      ),
      message('b2', day.add(const Duration(minutes: 7)), author: 'pablo'),
      message('b3', day.add(const Duration(hours: 1)), author: 'pablo'),
      message('m1', day.add(const Duration(days: 1)), own: true),
    ]);
    expect(shape(items), [
      'day',
      'a1:first',
      'a2:middle',
      'a3:last',
      'b1:single',
      'n:single',
      'b2:single',
      'b3:single',
      'day',
      'm1:single',
    ]);
  });

  test('day separators say today, yesterday or the date', () {
    final today = DateTime(2026, 9, 25, 9);
    expect(dayLabel(DateTime(2026, 9, 25), now: today), 'Hoy');
    expect(dayLabel(DateTime(2026, 9, 24), now: today), 'Ayer');
    expect(dayLabel(DateTime(2026, 9, 2), now: today), '2/9/2026');
  });

  testWidgets('lost messages are said once, and what to do about them', (
    tester,
  ) async {
    await openChat(tester, phone, [
      message('n1', now, author: 'Lucía', notice: const NoticeView.outOfSync()),
      message('n2', now, notice: const NoticeView.outOfSync()),
    ]);
    expect(
      find.text(
        'Se han perdido mensajes de Lucía en esta conversación. Si no te '
        'llegan los nuevos, empieza otra conversación con esa persona.',
      ),
      findsOneWidget,
    );
    expect(
      find.text(
        'Se han perdido mensajes en esta conversación. Si no te llegan los '
        'nuevos, empieza otra o pide que la empiecen.',
      ),
      findsOneWidget,
    );
    // Nobody signed it, and there is no number to compare.
    expect(find.textContaining('firmado'), findsNothing);
    expect(find.textContaining('número de seguridad'), findsNothing);
  });

  testWidgets('a group names authors on the first bubble of each run', (
    tester,
  ) async {
    await openChat(tester, phone, [
      message('a1', now, author: 'Lucía'),
      message('a2', now, author: 'Lucía'),
      message('b1', now, author: 'Pablo'),
    ]);
    expect(find.text('Hoy'), findsOneWidget);
    Finder inBubble(String id, String text) => find.descendant(
      of: find.byKey(Key('message-$id')),
      matching: find.text(text),
    );
    expect(inBubble('a1', 'Lucía'), findsOneWidget);
    expect(inBubble('a2', 'Lucía'), findsNothing);
    expect(inBubble('b1', 'Pablo'), findsOneWidget);
    // The header names the group and how many people it has.
    expect(find.text('2 personas'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('a right click shows delivery per mailbox and copies the text', (
    tester,
  ) async {
    String? copied;
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      SystemChannels.platform,
      (call) async {
        if (call.method == 'Clipboard.setData') {
          copied = (call.arguments as Map)['text'] as String;
        }
        return null;
      },
    );
    addTearDown(
      () => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        null,
      ),
    );
    await openChat(tester, desktop, [
      message(
        'mine',
        now,
        own: true,
        delivery: const [
          'accepted',
          'undeliverable (mailbox refused)',
          'undeliverable (device revoked)',
          'queued (own device)',
          'accepted (relay keeps it until 9) (own device)',
        ],
      ),
    ]);
    await tester.tap(find.text('text mine'), buttons: kSecondaryButton);
    await tester.pumpAndSettle();
    expect(find.byType(AlertDialog), findsOneWidget);
    expect(find.text('Buzón 1'), findsOneWidget);
    expect(
      find.text('Aceptado por el servidor · lectura sin confirmar'),
      findsNWidgets(2),
    );
    for (final state in [
      'El buzón rechazó el mensaje',
      'Su dispositivo fue revocado y no lo recibirá',
      'Pendiente de envío a otro dispositivo tuyo',
    ]) {
      expect(find.text(state), findsOneWidget);
    }
    await tester.tap(find.text('Copiar texto'));
    await tester.pumpAndSettle();
    expect(copied, 'text mine');
    expect(find.text('Texto copiado'), findsOneWidget);
  });

  testWidgets('from 1200 dp the details stay open beside the conversation', (
    tester,
  ) async {
    await openChat(tester, desktop, [message('a1', now, author: 'Lucía')]);
    final details = find.byKey(const Key('conversation-details'));
    expect(details, findsNothing);
    await tester.tap(find.byTooltip('Detalles de la conversación'));
    await tester.pumpAndSettle();
    expect(details, findsOneWidget);
    expect(find.byType(AlertDialog), findsNothing);
    expect(find.byKey(const Key('message-draft')), findsOneWidget);
    await tester.tap(find.byTooltip('Detalles de la conversación'));
    await tester.pumpAndSettle();
    expect(details, findsNothing);
  });

  testWidgets('below 1200 dp the details open in a dialog', (tester) async {
    await openChat(tester, const Size(1000, 800), [
      message('a1', now, author: 'Lucía'),
    ]);
    await tester.tap(find.byTooltip('Detalles de la conversación'));
    await tester.pumpAndSettle();
    expect(
      find.descendant(
        of: find.byType(AlertDialog),
        matching: find.byKey(const Key('conversation-details')),
      ),
      findsOneWidget,
    );
    expect(find.text('Lucía'), findsWidgets);
  });

  testWidgets('an open conversation on a phone says when it is offline', (
    tester,
  ) async {
    final profile = HistoryProfile([group], [message('a1', now)])
      ..offline = true;
    await openHome(tester, phone, profile: profile);
    await tester.tap(find.byKey(const Key('conversation-g')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('conversation-offline')), findsOneWidget);
    expect(find.text('Sin conexión'), findsOneWidget);
    expect(find.byType(Composer), findsOneWidget);
  });

  testWidgets('a conversation says whose device collects no messages', (
    tester,
  ) async {
    final semantics = tester.ensureSemantics();
    final profile = HistoryProfile(
      [
        group,
        chatWith('h', [peer('lucia', 'Lucía')]),
      ],
      [message('a1', now)],
    )..syncResult = synced(blocked: [full('g', 'lucia')]);
    await openHome(tester, phone, profile: profile);
    final notice = find.byKey(const Key('device-full'));
    expect(notice, findsNothing, reason: 'it speaks of one conversation');
    await tester.tap(find.byKey(const Key('conversation-g')));
    await tester.pumpAndSettle();
    final said = find.text(
      'Un dispositivo de Lucía no está recogiendo mensajes. Los que van a ese '
      'dispositivo esperan aquí y se enviarán en orden.',
    );
    expect(find.descendant(of: notice, matching: said), findsOneWidget);
    expect(tester.getSemantics(said), isSemantics(isLiveRegion: true));
    semantics.dispose();

    final chat = tester
        .widget<ConversationsPage>(find.byType(ConversationsPage))
        .controller;
    final both = [full('g', 'pablo'), full('g', 'lucia')];
    profile.syncResult = synced(blocked: both);
    await chat.sync();
    await tester.pumpAndSettle();
    expect(
      find.textContaining('Hay dispositivos de Lucía, Pablo que no están'),
      findsOneWidget,
    );
    await chat.select('h');
    await tester.pumpAndSettle();
    expect(find.text('text a1'), findsOneWidget);
    expect(notice, findsNothing);
  });

  testWidgets('somebody without a name is said by their identifier', (
    tester,
  ) async {
    final row = chatWith('g', [peer('x', '4f3a91c2', named: false)]);
    final profile = HistoryProfile([row], [message('a1', now)])
      ..syncResult = synced(blocked: [full('g', 'x')]);
    await openHome(tester, phone, profile: profile);
    await tester.tap(find.byKey(const Key('conversation-g')));
    await tester.pumpAndSettle();
    expect(find.textContaining('Un dispositivo de 4f3a91c2 no'), findsOne);
  });

  final revoke = [
    find.byKey(const Key('revoke-other-device')),
    find.byKey(const Key('confirm-device-revocation')),
  ];

  testWidgets('a device of ones own that collects no messages can be revoked', (
    tester,
  ) async {
    final profile = AbandonedProfile([group], [message('a1', now)]);
    await openHome(tester, phone, profile: profile);
    final notice = find.byKey(const Key('own-device-full'));
    expect(notice, findsOneWidget);
    expect(find.text('Un dispositivo tuyo no recoge mensajes'), findsOneWidget);
    expect(
      find.text(
        'Dispositivo other-device. Abre Arveil en él para que los reciba o, si '
        'ya no lo usas, revócalo en Dispositivos.',
      ),
      findsOneWidget,
    );
    await tester.tap(find.byKey(const Key('conversation-g')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('device-full')), findsNothing);
    await tester.tap(find.byTooltip('Volver a conversaciones'));
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const Key('open-own-devices')));
    await tester.pumpAndSettle();
    expect(find.byType(DevicesPage), findsOneWidget);
    for (final button in revoke) {
      await tester.tap(button);
      await tester.pumpAndSettle();
    }
    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    expect(profile.revoked, isTrue);
    expect(notice, findsNothing);
  });

  testWidgets('its notice goes when it is revoked from the settings', (
    tester,
  ) async {
    final profile = AbandonedProfile([group], [message('a1', now)]);
    await openHome(tester, phone, profile: profile);
    await tester.tap(destination('Ajustes'));
    await tester.pumpAndSettle();
    final devices = find.byKey(const Key('open-devices'));
    await tester.ensureVisible(devices);
    for (final button in [devices, ...revoke]) {
      await tester.tap(button);
      await tester.pumpAndSettle();
    }
    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    await tester.tap(destination('Chats'));
    await tester.pumpAndSettle();
    expect(profile.revoked, isTrue);
    expect(find.byKey(const Key('own-device-full')), findsNothing);
  });

  testWidgets('a linked device says where the other one is revoked', (
    tester,
  ) async {
    final profile = AbandonedProfile([group], const [], administrator: false)
      ..syncResult = synced(
        blocked: [
          full('g', 'me', own: true),
          const BlockedDeviceView(
            groupId: 'g',
            identityId: 'me',
            deviceId: 'tablet',
            own: true,
          ),
        ],
      );
    await openHome(tester, phone, profile: profile);
    expect(
      find.text('2 dispositivos tuyos no recogen mensajes'),
      findsOneWidget,
    );
    expect(
      find.textContaining(
        'Dispositivos other-device, tablet. Abre Arveil en ellos para que los '
        'reciban o, si ya no los usas, revócalos desde el perfil administrador',
      ),
      findsOneWidget,
    );
    expect(find.byKey(const Key('open-own-devices')), findsNothing);
  });

  testWidgets('an empty conversation invites the first message', (
    tester,
  ) async {
    await openChat(tester, phone, const []);
    expect(find.text('Escribe el primer mensaje.'), findsOneWidget);
    expect(find.byType(EmptyState), findsOneWidget);
  });
}
