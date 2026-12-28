import 'dart:typed_data';
import 'dart:async';
import 'dart:convert';
import 'package:arveil/l10n/l10n.dart';
import 'package:arveil/main.dart';
import 'package:arveil/src/conversation_controller.dart';
import 'package:arveil/src/conversations_page.dart';
import 'package:arveil/src/design/design.dart';
import 'package:arveil/src/diagnostics.dart' show FailureLog, MailLog;
import 'package:arveil/src/profile_session.dart';
import 'package:arveil/src/rust/api/profile.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'widget_test.dart' show FakeProfile, full, relay, synced;

HistoryEventView event(int n, {String? text}) => HistoryEventView(
  cursor: n,
  eventId: 'event-$n',
  kind: 'sent',
  body: utf8.encode(text ?? 'message $n'),
  delivery: const ['queued'],
  createdAt: 1790000000 + n,
  own: true,
);
const row = ConversationView(
  groupId: 'group-a',
  creator: true,
  peerDevices: 1,
  peers: [],
  eventCount: 1,
  unread: 0,
  lastActivity: 0,
);

class ChatProfile extends FakeProfile {
  List<HistoryEventView> messages = [event(1)];
  Completer<SyncView>? network;
  Completer<ChatMutationView>? save;
  Completer<HistoryPageView>? history;
  Completer<List<ConversationView>>? initialRows;
  bool offline = false, failSave = false, partialCreate = false;
  CommandError? syncFailure, actionFailure;
  SyncView syncResult = synced();
  int sends = 0, syncs = 0, creates = 0;

  /// The numbers the last creation was given, one per route.
  List<String?>? createdNumbers;
  @override
  Future<List<ConversationView>> conversations() async => initialRows == null
      ? [row, if (asking) request]
      : await initialRows!.future;

  /// Someone who is not a contact asks to talk (ADR-012 §4).
  bool asking = false;
  String askingId = 'cafe';
  final answers = <(String, bool)>[];
  ConversationView get request => ConversationView(
    groupId: askingId,
    creator: false,
    peerDevices: 1,
    peers: const [],
    eventCount: 0,
    unread: 0,
    lastActivity: 1790000000,
    request: asked,
  );
  RequestView asked = const RequestView(
    from: 'a1a1a1a1a1',
    name: 'Ana',
    card: 'link',
    cardAt: 1790000000,
  );
  @override
  Future<void> answerRequest({
    required String groupId,
    required bool accept,
  }) async {
    answers.add((groupId, accept));
    asking = false;
  }

  final List<(String, int)> marks = [];
  @override
  Future<ReadMarkerView> markRead({
    required String groupId,
    required int cursor,
  }) async {
    marks.add((groupId, cursor));
    return ReadMarkerView(cursor: cursor, unread: 0);
  }

  @override
  Future<HistoryPageView> historyPage({
    required String groupId,
    int? before,
    required int limit,
  }) async {
    if (history != null && groupId == 'group-a') return history!.future;
    final all = messages
        .where((e) => before == null || e.cursor < before)
        .toList();
    final page = all.length > limit ? all.sublist(all.length - limit) : all;
    return HistoryPageView(
      events: page,
      next: all.length > page.length ? page.first.cursor : null,
    );
  }

  final List<String> searches = [];
  @override
  Future<HistoryPageView> searchHistory({
    required String groupId,
    required String text,
    int? before,
    required int limit,
  }) async {
    searches.add(text);
    final wanted = foldForSearch(text);
    final found = [
      for (final e in messages.reversed)
        if ((before == null || e.cursor < before) &&
            foldForSearch(utf8.decode(e.body)).contains(wanted))
          e,
    ];
    return HistoryPageView(events: found.take(limit).toList(), next: null);
  }

  @override
  Future<SyncView> sync_({required String bootstrap}) async {
    syncs++;
    if (network != null) return network!.future;
    if (offline) {
      throw const CommandError.transport(
        operation: 'sync',
        reason: 'PRIVATE_DIAGNOSTIC',
      );
    }
    if (syncFailure case final failure?) throw failure;
    return syncResult;
  }

  @override
  Future<ChatMutationView> queueMessage({
    required String groupId,
    required String text,
  }) async {
    sends++;
    if (actionFailure case final failure?) throw failure;
    if (save != null) return save!.future;
    if (failSave) {
      throw const CommandError.storage(
        operation: 'queue',
        reason: 'PRIVATE_DIAGNOSTIC',
      );
    }
    final item = event(messages.length + 1, text: text);
    messages.add(item);
    return ChatMutationView(groupId: groupId, eventId: item.eventId);
  }

  @override
  Future<List<RoutePreviewView>> previewRoutes({
    required List<String> routes,
  }) async => const [
    RoutePreviewView(
      identityId: 'identity',
      deviceId: 'device',
      safetyNumber: '12345 67890',
    ),
  ];
  @override
  Future<ChatMutationView> createConversation({
    required String bootstrap,
    required List<String> routes,
    required List<String?> safetyNumbers,
  }) async {
    creates++;
    if (actionFailure case final failure?) throw failure;
    createdNumbers = safetyNumbers;
    return ChatMutationView(
      groupId: 'group-a',
      warning: partialCreate
          ? const CommandError.transport(
              operation: 'create',
              reason: 'PRIVATE_DIAGNOSTIC',
            )
          : null,
    );
  }
}

class ActivityProfile extends ChatProfile {
  ActivityProfile(this.activity);
  final StreamController<ActivityView> activity;
  int activityStarts = 0, activityStops = 0;

  @override
  BigInt startActivity() => BigInt.from(++activityStarts);

  @override
  Stream<ActivityView> watchActivity({required BigInt generation}) =>
      activity.stream;

  @override
  void stopActivity({required BigInt generation}) => activityStops++;
}

void main() {
  testWidgets('route rebuild retains the conversation controller and draft', (
    tester,
  ) async {
    final profile = ChatProfile()
      ..state = const SetupView(
        administrator: false,
        recoveryWarning: false,
        kitStale: false,
        stage: SetupStage.ready,
        bootstrap: relay,
      );
    final session = ProfileSession(opener: () async => profile);
    addTearDown(session.dispose);
    await tester.pumpWidget(ArveilApp(session: session));
    await tester.tap(find.text('Abrir perfil'));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('conversation-group-a')));
    await tester.pumpAndSettle();
    await tester.enterText(
      find.byKey(const Key('message-draft')),
      'unsent draft',
    );
    final page = find.byType(ConversationsPage);
    final controller = tester.widget<ConversationsPage>(page).controller;
    ModalRoute.of(tester.element(page))!.changedExternalState();
    await tester.pumpAndSettle();
    expect(tester.widget<ConversationsPage>(page).controller, same(controller));
    expect(controller.selected, 'group-a');
    expect(find.text('unsent draft'), findsOneWidget);
    await tester.pumpWidget(const SizedBox());
  });
  testWidgets('backgrounding during startup keeps automatic sync paused', (
    tester,
  ) async {
    final profile = ChatProfile()
      ..initialRows = Completer<List<ConversationView>>();
    final chat = ConversationController(profile, relay);
    await tester.pumpWidget(
      MaterialApp(home: ConversationsPage(controller: chat)),
    );
    for (final state in [
      AppLifecycleState.inactive,
      AppLifecycleState.hidden,
      AppLifecycleState.paused,
    ]) {
      tester.binding.handleAppLifecycleStateChanged(state);
    }
    profile.initialRows!.complete([row]);
    await tester.pumpAndSettle();
    await tester.pump(const Duration(seconds: 30));
    expect(profile.syncs, 0);

    for (final state in [
      AppLifecycleState.hidden,
      AppLifecycleState.inactive,
      AppLifecycleState.resumed,
    ]) {
      tester.binding.handleAppLifecycleStateChanged(state);
    }
    await tester.pumpAndSettle();
    expect(profile.syncs, 1);
    await tester.pump(const Duration(seconds: 10));
    await tester.pumpAndSettle();
    expect(profile.syncs, 2);
    await tester.pumpWidget(const SizedBox());
  });
  test(
    'history answers during blocked sync and a second sync drains queued work',
    () async {
      final profile = ChatProfile()..network = Completer<SyncView>();
      final chat = ConversationController(profile, relay);
      addTearDown(chat.dispose);
      await chat.start(automatic: false);
      final sync = chat.sync();
      var joinedFinished = false;
      final joined = chat.sync().then((_) => joinedFinished = true);
      expect(joinedFinished, isFalse);
      await chat.select('group-a');
      expect(chat.events.single.eventId, 'event-1');
      expect(await chat.send('persisted while offline'), isTrue);
      expect(profile.sends, 1);
      profile.network!.complete(synced());
      await sync;
      await joined;
      expect(joinedFinished, isTrue);
      expect(profile.syncs, 2);
      expect(chat.events.length, 2);
    },
  );
  test(
    'a sync that stopped at its limit goes on until nothing waits',
    () async {
      final profile = ChatProfile()..network = Completer<SyncView>();
      final chat = ConversationController(profile, relay);
      addTearDown(chat.dispose);
      await chat.start(automatic: false);
      final seen = <(SyncState, DateTime?)>[];
      final sync = chat.sync();
      final first = profile.network!;
      profile.network = Completer<SyncView>();
      chat.addListener(() => seen.add((chat.syncState, chat.lastSynced)));
      first.complete(synced(read: 500, more: true));
      await pumpEventQueue();
      expect(profile.syncs, 2);
      expect(seen, isNotEmpty);
      expect(seen.toSet(), {(SyncState.syncing, null)});
      profile.network!.complete(synced(read: 1));
      await sync;
      expect(profile.syncs, 2);
      expect(chat.syncState, SyncState.synced);
      expect(chat.lastSynced, isNotNull);
    },
  );
  test('only a whole sync says which conversations wait', () async {
    final profile = ChatProfile()..network = Completer<SyncView>();
    final chat = ConversationController(profile, relay);
    addTearDown(chat.dispose);
    MailLog.clear();
    await chat.start(automatic: false);
    Future<void> answer(SyncView result) async {
      final sync = profile.network!;
      profile.network = Completer<SyncView>();
      sync.complete(result);
      await pumpEventQueue();
    }

    unawaited(chat.sync());
    await answer(synced(read: 498, rejected: 2, more: true));
    final blocked = [full('group-a', 'lucia')];
    await answer(
      synced(rejected: 1, waiting: 3, waitingIn: ['group-a'], blocked: blocked),
    );
    expect(chat.blocked, blocked);
    expect(chat.waitingIn, ['group-a']);
    expect((MailLog.discarded, MailLog.waiting), (3, 3));
    // Nothing is known of what waits until the next one ends.
    unawaited(chat.sync());
    await answer(synced(read: 500, more: true));
    expect(chat.waitingIn, ['group-a']);
    expect((MailLog.discarded, MailLog.waiting), (3, 3));
    expect(chat.blocked, blocked);
    await answer(synced(read: 1));
    expect(chat.blocked, isEmpty);
    expect(chat.waitingIn, isEmpty);
    expect((MailLog.discarded, MailLog.waiting), (3, 0));
  });
  test('a sync that has begun to read goes on without the focus', () async {
    final profile = ChatProfile()..network = Completer<SyncView>();
    final chat = ConversationController(profile, relay);
    addTearDown(chat.dispose);
    await chat.start(automatic: false);
    chat.setActive(true);
    // The focus goes away between one round and the next.
    chat.onSnapshot = (_) => chat.setActive(false);
    final first = profile.network!;
    profile.network = Completer<SyncView>();
    first.complete(synced(read: 500, more: true));
    await pumpEventQueue();
    expect((profile.syncs, chat.syncState), (2, SyncState.syncing));
    profile.network!.complete(synced(read: 1));
    await pumpEventQueue();
    expect(profile.syncs, 2);
    expect((chat.syncing, chat.syncState), (false, SyncState.synced));
  });
  test('reading on after a failed round does not say offline', () async {
    final profile = ChatProfile()..offline = true;
    final chat = ConversationController(profile, relay);
    addTearDown(chat.dispose);
    await chat.start(automatic: false);
    // Asked for again while the failed round ends.
    chat.onSnapshot = (_) {
      chat.onSnapshot = null;
      profile.network = Completer<SyncView>();
      unawaited(chat.sync());
    };
    final sync = chat.sync();
    await pumpEventQueue();
    expect((profile.syncs, chat.syncState), (2, SyncState.offline));
    final second = profile.network!;
    profile.network = Completer<SyncView>();
    second.complete(synced(read: 500, more: true));
    await pumpEventQueue();
    expect((profile.syncs, chat.syncState), (3, SyncState.syncing));
    expect(chat.networkError, isNull);
    profile.network!.complete(synced(read: 1));
    await sync;
    expect(chat.syncState, SyncState.synced);
  });
  testWidgets('activity notices sync at once and slow polling (ADR-014)', (
    tester,
  ) async {
    final activity = StreamController<ActivityView>();
    final profile = ActivityProfile(activity);
    final chat = ConversationController(profile, relay);
    await tester.pumpWidget(
      MaterialApp(home: ConversationsPage(controller: chat)),
    );
    await tester.pumpAndSettle();
    expect(profile.syncs, 1);
    expect(profile.activityStarts, 1);

    // Subscribed: ten seconds pass without a poll.
    activity.add(ActivityView.listening);
    await tester.pump();
    await tester.pump(const Duration(seconds: 30));
    await tester.pumpAndSettle();
    expect(profile.syncs, 1);

    // A notice syncs at once.
    activity.add(ActivityView.activity);
    await tester.pump();
    await tester.pumpAndSettle();
    expect(profile.syncs, 2);

    // Disconnected: polling returns to every ten seconds.
    activity.add(ActivityView.disconnected);
    await tester.pump();
    await tester.pump(const Duration(seconds: 10));
    await tester.pumpAndSettle();
    expect(profile.syncs, 3);

    // Leaving the foreground stops the subscription.
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
    await tester.pumpAndSettle();
    expect(profile.activityStops, 1);
    // The page owns the controller and disposes it.
    await tester.pumpWidget(const SizedBox());
    unawaited(activity.close());
  });

  test('late history cannot overwrite a new selection', () async {
    final profile = ChatProfile()..history = Completer<HistoryPageView>();
    final chat = ConversationController(profile, relay);
    addTearDown(chat.dispose);
    final first = chat.select('group-a');
    await chat.select('group-b');
    profile.history!.complete(HistoryPageView(events: [event(99)]));
    await first;
    expect(chat.selected, 'group-b');
    expect(chat.events.single.eventId, 'event-1');
    expect(chat.loading, isFalse);
  });
  test(
    'pagination with concurrent arrivals stays contiguous without duplicates',
    () async {
      final profile = ChatProfile()
        ..messages = List.generate(130, (i) => event(i + 1));
      final chat = ConversationController(profile, relay);
      addTearDown(chat.dispose);
      await chat.select('group-a');
      expect(chat.events.length, 50);
      await chat.older();
      expect(chat.events.length, 100);
      profile.messages.add(event(131));
      await chat.refresh();
      await chat.older();
      expect(
        chat.events.map((e) => e.cursor),
        List.generate(131, (i) => i + 1),
      );
      expect(chat.before, isNull);
    },
  );
  test(
    'background refresh preserves history already opened beyond ten pages',
    () async {
      final profile = ChatProfile()
        ..messages = List.generate(630, (i) => event(i + 1));
      final chat = ConversationController(profile, relay);
      addTearDown(chat.dispose);
      await chat.select('group-a');
      for (var i = 0; i < 10; i++) {
        await chat.older();
      }
      final oldest = chat.events.first.cursor;
      profile.messages.add(event(631));
      await chat.refresh();
      expect(chat.events.any((e) => e.cursor == oldest), isTrue);
      expect(chat.events.last.cursor, 631);
      expect(
        chat.events.map((e) => e.eventId).toSet().length,
        chat.events.length,
      );
    },
  );
  testWidgets(
    'received text is rendered and relay acceptance never claims human reading',
    (tester) async {
      await tester.pumpWidget(
        MaterialApp(
          home: Scaffold(
            body: Column(
              children: [
                MessageBubble(
                  event: HistoryEventView(
                    cursor: 1,
                    eventId: 'in',
                    kind: 'received',
                    body: utf8.encode('received body'),
                    delivery: const [],
                    createdAt: 1790000000,
                    own: false,
                  ),
                ),
                MessageBubble(
                  event: HistoryEventView(
                    cursor: 2,
                    eventId: 'out',
                    kind: 'sent',
                    body: utf8.encode('sent body'),
                    delivery: const ['accepted'],
                    createdAt: 1790000000,
                    own: true,
                  ),
                ),
              ],
            ),
          ),
        ),
      );
      expect(find.text('received body'), findsOneWidget);
      // The bubble shows an icon; its details say what the server did.
      await tester.longPress(find.text('received body'));
      await tester.pumpAndSettle();
      expect(find.text('Recibido en este dispositivo'), findsOneWidget);
      await tester.tap(find.text('Cerrar'));
      await tester.pumpAndSettle();
      await tester.longPress(find.text('sent body'));
      await tester.pumpAndSettle();
      expect(find.text('Buzón 1'), findsOneWidget);
      expect(
        find.text('Aceptado por el servidor · lectura sin confirmar'),
        findsOneWidget,
      );
      expect(find.textContaining('leído'), findsNothing);
    },
  );
  Future<ConversationController> open(
    WidgetTester tester,
    ChatProfile profile,
  ) async {
    tester.view.physicalSize = const Size(390, 844);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);
    final chat = ConversationController(profile, relay);
    await tester.pumpWidget(
      MaterialApp(home: ConversationsPage(controller: chat)),
    );
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('conversation-group-a')));
    await tester.pumpAndSettle();
    return chat;
  }

  testWidgets(
    'offline acceptance clears its draft and sync retry never resends',
    (tester) async {
      final profile = ChatProfile()..offline = true;
      final chat = await open(tester, profile);
      await tester.enterText(
        find.byKey(const Key('message-draft')),
        'offline text',
      );
      await tester.tap(find.byKey(const Key('send-message')));
      await tester.pumpAndSettle();
      expect(
        tester
            .widget<TextField>(find.byKey(const Key('message-draft')))
            .controller!
            .text,
        isEmpty,
      );
      expect(find.text('offline text'), findsOneWidget);
      expect(find.textContaining('PRIVATE_DIAGNOSTIC'), findsNothing);
      profile.offline = false;
      await chat.sync();
      await tester.pumpAndSettle();
      expect(profile.sends, 1);
      expect(tester.takeException(), isNull);
      await tester.pumpWidget(const SizedBox());
    },
  );
  testWidgets(
    'failed save keeps draft, double send disabled, newer draft preserved',
    (tester) async {
      final profile = ChatProfile()..failSave = true;
      final chat = await open(tester, profile);
      await tester.enterText(find.byKey(const Key('message-draft')), 'keep me');
      await tester.tap(find.byKey(const Key('send-message')));
      await tester.pumpAndSettle();
      expect(
        tester
            .widget<TextField>(find.byKey(const Key('message-draft')))
            .controller!
            .text,
        'keep me',
      );
      expect(find.textContaining('PRIVATE_DIAGNOSTIC'), findsNothing);
      profile.save = Completer<ChatMutationView>();
      await tester.tap(find.byKey(const Key('send-message')));
      await tester.pump();
      expect(
        tester
            .widget<IconButton>(find.byKey(const Key('send-message')))
            .onPressed,
        isNull,
      );
      expect(await chat.send('duplicate'), isFalse);
      await tester.enterText(
        find.byKey(const Key('message-draft')),
        'next draft',
      );
      profile.save!.complete(
        const ChatMutationView(groupId: 'group-a', eventId: 'event-2'),
      );
      await tester.pumpAndSettle();
      expect(
        tester
            .widget<TextField>(find.byKey(const Key('message-draft')))
            .controller!
            .text,
        'next draft',
      );
      expect(profile.sends, 2);
      await tester.pumpWidget(const SizedBox());
    },
  );
  testWidgets(
    'a conversation is created without a box to tick; a changed route is prepared again',
    (tester) async {
      final profile = ChatProfile()..partialCreate = true;
      await open(tester, profile);
      // Tall enough that the whole form is built at once.
      tester.view.physicalSize = const Size(390, 3200);
      await tester.pumpAndSettle();
      await tester.tap(find.byTooltip('Volver a conversaciones'));
      await tester.pumpAndSettle();
      await tester.tap(find.byTooltip('Nueva conversación'));
      await tester.pumpAndSettle();
      await tester.enterText(
        find.byKey(const Key('peer-routes')),
        'first-route',
      );
      await tester.tap(find.text('Preparar comparación'));
      await tester.pumpAndSettle();
      // Verifying is done later, from the conversation or in person
      // (ADR-012 §4): nothing here asks to tick that it was compared.
      expect(find.byType(CheckboxListTile), findsNothing);
      await tester.ensureVisible(find.byKey(const Key('compare-later')));
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('compare-later')), findsOneWidget);
      await tester.enterText(
        find.byKey(const Key('peer-routes')),
        'changed-route',
      );
      await tester.pump();
      expect(find.byKey(const Key('create-conversation')), findsNothing);
      await tester.tap(find.text('Preparar comparación'));
      await tester.pumpAndSettle();
      await tester.ensureVisible(find.byKey(const Key('compare-later')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('create-conversation')));
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('peer-routes')), findsNothing);
      expect(find.textContaining('Conversación guardada.'), findsOneWidget);
      expect(profile.creates, 1);
      expect(profile.createdNumbers, [null], reason: 'nobody is verified here');
      expect(find.textContaining('PRIVATE_DIAGNOSTIC'), findsNothing);
      expect(tester.takeException(), isNull);
      await tester.pumpWidget(const SizedBox());
    },
  );

  testWidgets('a request waits apart and is answered from the chat list', (
    tester,
  ) async {
    final profile = ChatProfile()..asking = true;
    await open(tester, profile);
    await tester.tap(find.byTooltip('Volver a conversaciones'));
    await tester.pumpAndSettle();
    expect(find.text('Solicitudes'), findsOneWidget);
    expect(find.text('Ana quiere hablar contigo'), findsOneWidget);
    expect(find.textContaining('Usó tu enlace del'), findsOneWidget);
    expect(
      find.byKey(const Key('conversation-cafe')),
      findsNothing,
      reason: 'a request is not listed as a conversation',
    );
    await tester.tap(find.byKey(const Key('request-accept-cafe')));
    await tester.pumpAndSettle();
    expect(profile.answers, [('cafe', true)]);
    expect(find.text('Solicitudes'), findsNothing);
    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('a request without a name is shown whatever its identifier', (
    tester,
  ) async {
    for (final (id, shown) in [
      ('', ''),
      ('ab', 'ab'),
      ('cafe', 'cafe'),
      ('0123456789abcdef' * 4, '01234567'),
    ]) {
      final profile = ChatProfile()
        ..asking = true
        ..askingId = id
        ..asked = const RequestView(card: 'none');
      await open(tester, profile);
      await tester.tap(find.byTooltip('Volver a conversaciones'));
      await tester.pumpAndSettle();
      expect(tester.takeException(), isNull, reason: 'identifier "$id"');
      final request = find.byKey(Key('request-$id'));
      final title = find.descendant(
        of: request,
        matching: find.text('Alguien quiere hablar contigo ($shown)'),
      );
      expect(title, findsOneWidget);
      await tester.pumpWidget(const SizedBox());
    }
  });

  testWidgets(
    'group messages name their author, and own messages from another device sit on the own side',
    (tester) async {
      HistoryEventView message(
        String id, {
        required bool own,
        String? label,
        String kind = 'received',
      }) => HistoryEventView(
        cursor: 1,
        eventId: id,
        kind: kind,
        body: utf8.encode('body $id'),
        delivery: const [],
        createdAt: 1790000000,
        senderLabel: label,
        own: own,
      );
      await tester.pumpWidget(
        MaterialApp(
          home: Scaffold(
            body: Column(
              children: [
                MessageBubble(
                  event: message('lucia', own: false, label: 'Lucía'),
                  showSender: true,
                ),
                MessageBubble(
                  event: message('pair', own: false, label: 'Pablo'),
                ),
                MessageBubble(event: message('mine', own: true)),
              ],
            ),
          ),
        ),
      );
      Finder inBubble(String id, Finder finder) =>
          find.descendant(of: find.byKey(Key('message-$id')), matching: finder);
      expect(inBubble('lucia', find.text('Lucía')), findsOneWidget);
      // One other person: the author is obvious and not repeated.
      expect(inBubble('pair', find.text('Pablo')), findsNothing);
      final time = clockTime(
        DateTime.fromMillisecondsSinceEpoch(1790000000 * 1000),
      );
      expect(inBubble('lucia', find.text(time)), findsOneWidget);
      final mine = tester.widget<Align>(
        inBubble('mine', find.byType(Align)).first,
      );
      expect(mine.alignment, Alignment.centerRight);
      await tester.longPress(find.text('body mine'));
      await tester.pumpAndSettle();
      expect(
        find.text('Enviado desde otro de tus dispositivos'),
        findsOneWidget,
      );
    },
  );

  test('recorded times show the hour today and the date otherwise', () {
    final at = DateTime(2026, 9, 25, 18, 4);
    final seconds = at.millisecondsSinceEpoch ~/ 1000;
    expect(recordedTime(seconds, now: DateTime(2026, 9, 25, 23)), '18:04');
    expect(
      recordedTime(seconds, now: DateTime(2026, 9, 26, 9)),
      '25/9/2026 18:04',
    );
  });

  test('the clock follows the system: 24 hours or a.\u00a0m./p.\u00a0m.', () {
    // Local times built from their parts: no time zone changes the result.
    expect(clockTime(DateTime(2026, 9, 25, 8, 5), use24: true), '08:05');
    expect(
      clockTime(DateTime(2026, 9, 25, 18, 4), use24: false),
      '6:04\u00a0p.\u00a0m.',
    );
    expect(
      clockTime(DateTime(2026, 9, 25, 0, 30), use24: false),
      '12:30\u00a0a.\u00a0m.',
    );
    expect(
      clockTime(DateTime(2026, 9, 25, 12), use24: false),
      '12:00\u00a0p.\u00a0m.',
    );
    expect(
      clockTime(DateTime(2026, 9, 25, 8, 5), use24: false),
      '8:05\u00a0a.\u00a0m.',
    );

    final dispatcher = TestWidgetsFlutterBinding.instance.platformDispatcher;
    addTearDown(() => dispatcher.alwaysUse24HourFormatTestValue = true);
    dispatcher.alwaysUse24HourFormatTestValue = false;
    final seconds = DateTime(2026, 9, 25, 18, 4).millisecondsSinceEpoch ~/ 1000;
    expect(
      listTime(seconds, now: DateTime(2026, 9, 25, 23)),
      '6:04\u00a0p.\u00a0m.',
    );
    expect(
      recordedTime(seconds, now: DateTime(2026, 9, 26, 9)),
      '25/9/2026 6:04\u00a0p.\u00a0m.',
    );
  });

  testWidgets('opening a conversation marks what it shows as read, once', (
    tester,
  ) async {
    final profile = ChatProfile()..messages = [event(1), event(2)];
    final chat = await open(tester, profile);
    expect(profile.marks, [('group-a', 2)]);
    await chat.refresh();
    await tester.pumpAndSettle();
    expect(profile.marks, [('group-a', 2)], reason: 'same cursor, no new mark');
    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('rows show who wrote last, when, and what is unread', (
    tester,
  ) async {
    final semantics = tester.ensureSemantics();
    PeerView peer(String id, String label) => PeerView(
      identityId: id,
      deviceId: 'device-$id',
      label: label,
      named: true,
      own: false,
      verified: true,
      revoked: false,
    );
    LastEventView last(String preview, {String? label, bool own = false}) =>
        LastEventView(
          cursor: 1,
          kind: own ? 'sent' : 'received',
          preview: preview,
          senderLabel: label,
          own: own,
          createdAt: 1790000000,
          delivery: const [],
        );
    ConversationView conversation(
      String id,
      List<PeerView> peers,
      LastEventView event,
      int unread,
    ) => ConversationView(
      groupId: id,
      creator: true,
      peerDevices: peers.length,
      peers: peers,
      eventCount: 1,
      lastEvent: event,
      unread: unread,
      lastActivity: 1790000000,
    );
    final profile = ChatProfile()
      ..initialRows = Completer<List<ConversationView>>();
    final chat = ConversationController(profile, relay);
    await tester.pumpWidget(
      MaterialApp(home: ConversationsPage(controller: chat)),
    );
    profile.initialRows!.complete([
      conversation(
        'group-a',
        [peer('a', 'Lucía'), peer('b', 'Pablo')],
        last('¿Quién trae el postre?', label: 'Lucía'),
        3,
      ),
      conversation(
        'group-b',
        [peer('a', 'Lucía')],
        last('Llego a las nueve', own: true),
        0,
      ),
      conversation(
        'group-c',
        [peer('c', 'Mamá')],
        last('hola', label: 'Mamá'),
        1,
      ),
    ]);
    await tester.pumpAndSettle();
    expect(find.text('Lucía: ¿Quién trae el postre?'), findsOneWidget);
    expect(find.text('Tú: Llego a las nueve'), findsOneWidget);
    // With one other person the author is obvious and not repeated.
    expect(find.text('hola'), findsOneWidget);
    Finder badge(String group) => find.descendant(
      of: find.byKey(Key('conversation-$group')),
      matching: find.byType(UnreadBadge),
    );
    expect(badge('group-a'), findsOneWidget);
    expect(badge('group-b'), findsNothing);
    // The row reads as one node; the count is part of what it says.
    expect(
      find.bySemanticsLabel(RegExp('3 mensajes sin leer')),
      findsOneWidget,
    );
    expect(find.bySemanticsLabel(RegExp('1 mensaje sin leer')), findsOneWidget);
    semantics.dispose();
    await tester.pumpWidget(const SizedBox());
  });

  for (final (history, messages) in [
    ('with messages', [event(1)]),
    ('still empty', <HistoryEventView>[]),
  ]) {
    testWidgets('a conversation $history says that some cannot be read yet', (
      tester,
    ) async {
      final semantics = tester.ensureSemantics();
      final profile = ChatProfile()..messages = messages;
      final chat = await open(tester, profile);
      final band = find.byKey(const Key('messages-waiting'));
      expect(band, findsNothing);
      profile.syncResult = synced(waiting: 1, waitingIn: ['group-a']);
      await chat.sync();
      await tester.pumpAndSettle();
      expect(band, findsOneWidget);
      final said = find.text(
        'Hay mensajes que todavía no se pueden leer porque falta información '
        'de esta conversación. Aparecerán solos cuando llegue.',
      );
      expect(tester.getSemantics(said), isSemantics(isLiveRegion: true));
      semantics.dispose();
      // It speaks of that conversation, not of the list.
      await tester.tap(find.byTooltip('Volver a conversaciones'));
      await tester.pumpAndSettle();
      expect(band, findsNothing);
      await tester.pumpWidget(const SizedBox());
    });
  }

  test('device notices say who changed how many devices, never which', () {
    expect(
      noticeText(
        'Lucía',
        const NoticeView.devicesChanged(added: 1, removed: 0),
      ),
      'Lucía ha añadido un dispositivo.',
    );
    expect(
      noticeText(null, const NoticeView.devicesChanged(added: 2, removed: 1)),
      'Un contacto ha añadido 2 dispositivos y ha retirado un dispositivo.',
    );
  });

  testWidgets('a device notice asks to compare numbers unless verified', (
    tester,
  ) async {
    HistoryEventView notice(String id) => HistoryEventView(
      cursor: 1,
      eventId: id,
      kind: 'devices-changed',
      body: Uint8List(0),
      delivery: const [],
      createdAt: 1790000000,
      senderLabel: 'Lucía',
      own: false,
      notice: const NoticeView.devicesChanged(added: 1, removed: 0),
    );
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: Column(
            children: [
              MessageBubble(event: notice('verified'), senderVerified: true),
              MessageBubble(event: notice('unverified')),
            ],
          ),
        ),
      ),
    );
    expect(find.text('Lucía ha añadido un dispositivo.'), findsNWidgets(2));
    expect(
      find.text('El cambio está firmado por su identidad verificada.'),
      findsOneWidget,
    );
    expect(
      find.text('Compara su número de seguridad si no esperabas este cambio.'),
      findsOneWidget,
    );
    expect(find.byKey(const Key('message-verified')), findsNothing);
  });

  test('the sync line says when it last worked, never that mail arrived', () {
    final now = DateTime(2026, 9, 25, 18, 30);
    expect(syncStatusText(SyncState.never, null, now), 'Aún sin sincronizar');
    expect(
      syncStatusText(
        SyncState.synced,
        now.subtract(const Duration(seconds: 20)),
        now,
      ),
      'Sincronizado ahora',
    );
    expect(
      syncStatusText(
        SyncState.synced,
        now.subtract(const Duration(minutes: 2)),
        now,
      ),
      'Sincronizado hace 2 min',
    );
    expect(
      syncStatusText(SyncState.offline, DateTime(2026, 9, 25, 16, 5), now),
      'Sin conexión con tu servidor · última sincronización a las 16:05',
    );
    expect(
      syncStatusText(SyncState.refused, null, now),
      'El servidor rechazó la sincronización',
    );
    expect(
      syncStatusText(SyncState.localFailure, null, now),
      'No se pudo guardar en este dispositivo',
    );
  });

  testWidgets('a failure to save is this device\'s, not a server refusal', (
    tester,
  ) async {
    final profile = ChatProfile();
    final chat = await open(tester, profile);
    await chat.select(null);
    for (final (failure, advice) in [
      (
        const CommandError.storage(
          operation: 'sync',
          reason: 'PRIVATE_DIAGNOSTIC',
        ),
        'Comprueba el almacenamiento',
      ),
      (
        const CommandError.fileSystem(
          operation: 'sync',
          reason: 'PRIVATE_DIAGNOSTIC',
        ),
        'Comprueba el almacenamiento',
      ),
      (
        const CommandError.noSpace(operation: 'sync'),
        'No queda espacio en el dispositivo',
      ),
    ]) {
      profile.syncFailure = failure;
      await chat.sync();
      await tester.pumpAndSettle();
      expect(chat.syncState, SyncState.localFailure);
      expect(find.text('No se pudo guardar'), findsOneWidget);
      expect(
        find.textContaining('No se pudo guardar en este dispositivo'),
        findsOneWidget,
      );
      expect(find.textContaining(advice), findsOneWidget);
      expect(find.textContaining('servidor'), findsNothing);
      expect(find.textContaining('PRIVATE_DIAGNOSTIC'), findsNothing);
      // The next attempt does not turn it into a lack of connection.
      profile.network = Completer<SyncView>();
      final retry = chat.sync();
      await tester.pump();
      expect(chat.syncState, SyncState.syncing);
      expect(find.text('No se pudo guardar'), findsOneWidget);
      expect(find.text('Sin conexión'), findsNothing);
      profile.network!.complete(synced());
      profile.network = null;
      await retry;
    }
    // Sending or creating without room says so, not what else may be wrong.
    profile.actionFailure = const CommandError.noSpace(operation: 'any');
    await chat.select(row.groupId);
    expect(await chat.send('hola'), isFalse);
    expect(chat.error, contains('No queda espacio'));
    expect(await chat.create(['ruta'], [null]), isNull);
    expect(chat.error, contains('No queda espacio'));
    profile.actionFailure = null;
    await chat.select(null);
    profile.syncFailure = const CommandError.protocol(
      operation: 'sync',
      reason: '',
    );
    await chat.sync();
    await tester.pumpAndSettle();
    expect(chat.syncState, SyncState.refused);
    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('a sync that the server took in part says so and counts', (
    tester,
  ) async {
    FailureLog.clear();
    addTearDown(FailureLog.clear);
    final profile = ChatProfile()
      ..syncResult = synced(read: 1, failed: ['key-packages']);
    final chat = await open(tester, profile);
    await chat.select(null);
    await chat.sync();
    await tester.pumpAndSettle();
    expect((chat.syncState, chat.mailboxRead), (SyncState.incomplete, true));
    expect(chat.lastSynced, isNotNull);
    expect(FailureLog.codes, contains('refused:key-packages'));
    expect(find.text('Sincronización incompleta'), findsOneWidget);
    expect(
      find.text('Sincronización incompleta · última sincronización ahora'),
      findsOneWidget,
    );
    expect(
      find.textContaining('no aceptó una parte de la sincronización'),
      findsOneWidget,
    );
    profile.syncResult = synced();
    await chat.sync();
    await tester.pumpAndSettle();
    expect((chat.syncState, chat.networkError), (SyncState.synced, null));
    expect(find.textContaining('Sincronización incompleta'), findsNothing);
    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('a transport failure reads as offline, not as a server refusal', (
    tester,
  ) async {
    final profile = ChatProfile();
    final chat = await open(tester, profile);
    // On a phone the sync line heads the list.
    await chat.select(null);
    await chat.sync();
    await tester.pumpAndSettle();
    expect(chat.syncState, SyncState.synced);
    expect(chat.lastSynced, isNotNull);
    expect(find.byKey(const Key('sync-status')), findsOneWidget);

    profile.offline = true;
    await chat.sync();
    await tester.pumpAndSettle();
    expect(chat.syncState, SyncState.offline);
    expect(chat.lastSynced, isNotNull, reason: 'the last success is kept');
    expect(find.textContaining('Sin conexión con tu servidor'), findsOneWidget);
    expect(find.textContaining('PRIVATE_DIAGNOSTIC'), findsNothing);
    await tester.pumpWidget(const SizedBox());
  });
}
