import 'package:arveil/l10n/l10n.dart';
import 'package:arveil/main.dart';
import 'package:arveil/src/appearance_page.dart';
import 'package:arveil/src/contacts_page.dart';
import 'package:arveil/src/conversations_page.dart';
import 'package:arveil/src/profile_session.dart';
import 'package:arveil/src/rust/api/profile.dart';
import 'package:flutter/material.dart';
import 'package:flutter/semantics.dart';
import 'package:flutter_test/flutter_test.dart';

import 'chat_list_test.dart' show chatWith, peer, text;
import 'contacts_test.dart' show person;
import 'conversation_view_test.dart'
    show AbandonedProfile, HistoryProfile, message;
import 'navigation_test.dart' show phone;
import 'onboarding_test.dart' show AdminProfile;
import 'settings_test.dart' show SettingsProfile;
import 'widget_test.dart'
    show FakeProfile, destination, full, invitation, relay, synced;

final at = DateTime.now().copyWith(hour: 18, minute: 40);

class RichProfile extends HistoryProfile {
  RichProfile()
    : super(
        [
          chatWith(
            'g',
            // Unverified, so the header offers to verify and the details
            // show the number to compare.
            [
              peer(
                'lucia',
                'Lucía Fernández de la Vega',
                verified: false,
                safetyNumber: '40512 83307 19264 55871 02938 67145 38820 91476',
              ),
            ],
            last: text('Un mensaje largo para una sola línea de la lista'),
            unread: 12,
            activity: at.millisecondsSinceEpoch ~/ 1000,
          ),
        ],
        [
          message('a', at, author: 'Lucía Fernández de la Vega'),
          message('b', at, own: true, delivery: const ['accepted']),
        ],
      );

  @override
  Future<List<ContactView>> contacts() async => [
    person(verified: true),
    person(id: 'b', name: 'Bruno Díaz del Castillo'),
  ];
}

Future<void> openRich(WidgetTester tester, {FakeProfile? profile}) async {
  tester.view.physicalSize = phone;
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.resetPhysicalSize);
  addTearDown(tester.view.resetDevicePixelRatio);
  final opened = profile ?? RichProfile();
  final session = ProfileSession(opener: () async => opened);
  addTearDown(session.dispose);
  await tester.pumpWidget(ArveilApp(session: session));
  await settle(tester, find.text('Abrir perfil'));
}

/// Something waits for a conversation, in both directions, and then the
/// connection is lost.
class CutProfile extends RichProfile {
  bool _read = false;

  @override
  Future<SyncView> sync_({required String bootstrap}) async {
    if (_read) {
      throw const CommandError.transport(operation: 'sync', reason: '');
    }
    _read = true;
    return synced(waiting: 1, waitingIn: ['g'], blocked: [full('g', 'lucia')]);
  }
}

/// Scrolls [finder] into view, building it first if a lazy list has not.
Future<void> reveal(WidgetTester tester, Finder finder) async {
  if (finder.evaluate().isEmpty) {
    await tester.scrollUntilVisible(
      finder,
      150,
      scrollable: find.byType(Scrollable).hitTestable().first,
    );
  }
  await tester.ensureVisible(finder);
  await tester.pumpAndSettle();
}

Future<void> settle(WidgetTester tester, Finder finder) async {
  await reveal(tester, finder);
  await tester.tap(finder);
  await tester.pumpAndSettle();
}

Future<void> back(WidgetTester tester) async {
  await tester.tap(find.byType(BackButton));
  await tester.pumpAndSettle();
}

void main() {
  testWidgets('a message reads as who, when and what, with its state', (
    tester,
  ) async {
    final semantics = tester.ensureSemantics();
    await openRich(tester);
    await tester.tap(find.byKey(const Key('conversation-g')));
    await tester.pumpAndSettle();
    final time = clockTime(at);
    expect(
      find.bySemanticsLabel('Lucía Fernández de la Vega, $time: text a'),
      findsOneWidget,
    );
    expect(
      find.bySemanticsLabel('Tú, $time: text b. Aceptado por el servidor'),
      findsOneWidget,
    );
    semantics.dispose();
  });

  testWidgets('a settings heading and each row are stops of their own', (
    tester,
  ) async {
    final semantics = tester.ensureSemantics();
    await openRich(tester);
    await settle(tester, destination('Ajustes'));
    // A group whose only tappable row folded the heading into it read as
    // one pressable heading: «Conexión, Claves para grupos nuevos…».
    for (final (heading, row) in [
      ('Tu identidad', 'my-card'),
      ('Conexión', 'open-keys'),
    ]) {
      await reveal(tester, find.byKey(Key(row)));
      expect(
        tester.getSemantics(find.text(heading)),
        isSemantics(label: heading, isHeader: true, hasTapAction: false),
      );
      final node = tester.getSemantics(find.byKey(Key(row)));
      expect(
        node,
        isSemantics(isButton: true, hasTapAction: true, isHeader: false),
      );
      expect(node.label, isNot(contains(heading)));
      if (row == 'my-card') {
        // The row above it says what this device is and does nothing.
        final identity = tester.getSemantics(
          find.text('Este dispositivo administra tus dispositivos'),
        );
        expect(identity, isSemantics(hasTapAction: false));
        expect(identity.label, isNot(contains(heading)));
        expect(node.label, isNot(contains('administra')));
      }
    }
    semantics.dispose();
  });

  testWidgets('the text size slider says what it sizes, and the size once', (
    tester,
  ) async {
    final semantics = tester.ensureSemantics();
    await openRich(tester);
    await settle(tester, destination('Ajustes'));
    final appearance = find.byKey(const Key('open-appearance'));
    await tester.scrollUntilVisible(appearance, 100);
    await settle(tester, appearance);
    await reveal(tester, find.byKey(const Key('text-size')));
    expect(
      tester.getSemantics(find.byKey(const Key('text-size'))),
      isSemantics(
        label: 'Tamaño del texto',
        value: '100 %',
        increasedValue: '110 %',
        isSlider: true,
      ),
    );
    expect(find.text('100 %'), findsOneWidget);
    semantics.dispose();
  });

  testWidgets('reduced motion shows a new screen without moving it', (
    tester,
  ) async {
    tester.platformDispatcher.accessibilityFeaturesTestValue =
        const FakeAccessibilityFeatures(disableAnimations: true);
    addTearDown(tester.platformDispatcher.clearAccessibilityFeaturesTestValue);
    await openRich(tester, profile: SettingsProfile());
    await tester.tap(destination('Ajustes'));
    await tester.pumpAndSettle();
    final row = find.byKey(const Key('open-appearance'));
    await tester.scrollUntilVisible(row, 100);
    await tester.ensureVisible(row);
    await tester.pumpAndSettle();
    await tester.tap(row);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 40));
    expect(tester.getTopLeft(find.byType(AppearancePage)), Offset.zero);
    expect(tester.getSize(find.byType(AppearancePage)), phone);
  });

  testWidgets('without reduced motion the same screen does move in', (
    tester,
  ) async {
    await openRich(tester, profile: SettingsProfile());
    await tester.tap(destination('Ajustes'));
    await tester.pumpAndSettle();
    final row = find.byKey(const Key('open-appearance'));
    await tester.scrollUntilVisible(row, 100);
    await tester.ensureVisible(row);
    await tester.pumpAndSettle();
    await tester.tap(row);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 40));
    final rect = tester.getRect(find.byType(AppearancePage));
    expect(rect, isNot(Offset.zero & phone));
    await tester.pumpAndSettle();
  });

  group('at 200 % text a phone shows every main screen without overflow', () {
    testWidgets('welcome, ways in, invitation and kit offer', (tester) async {
      tester.platformDispatcher.textScaleFactorTestValue = 2;
      addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
      await openRich(tester, profile: AdminProfile());
      expect(tester.takeException(), isNull);
      await settle(tester, find.text('Unirme con una invitación'));
      await reveal(tester, find.byKey(const Key('invite-open')));
      expect(tester.takeException(), isNull);
      await reveal(
        tester,
        find.text('Tengo los datos de una invitación anterior'),
      );
      await settle(
        tester,
        find.text('Tengo los datos de una invitación anterior'),
      );
      // At this size the fields sit below the explanation.
      await reveal(tester, find.byKey(const Key('bootstrap')));
      await tester.enterText(find.byKey(const Key('bootstrap')), relay);
      await settle(tester, find.byKey(const Key('enroll-next')));
      await reveal(tester, find.byKey(const Key('invite')));
      await tester.enterText(find.byKey(const Key('invite')), invitation);
      await settle(tester, find.text('Crear identidad y unirme'));
      await reveal(tester, find.byKey(const Key('kit-offer-risk')));
      expect(find.byKey(const Key('kit-offer-risk')), findsOneWidget);
      expect(tester.takeException(), isNull);
    });

    testWidgets('chats, conversation, details, contacts and settings', (
      tester,
    ) async {
      await openRich(tester);
      tester.platformDispatcher.textScaleFactorTestValue = 2;
      addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
      await tester.pumpAndSettle();
      expect(tester.takeException(), isNull, reason: 'chat list');
      await settle(tester, find.byKey(const Key('conversation-g')));
      expect(tester.takeException(), isNull, reason: 'conversation');
      await settle(tester, find.byTooltip('Detalles de la conversación'));
      expect(tester.takeException(), isNull, reason: 'details');
      // The number to compare fills the sheet at this size: back closes it.
      await reveal(tester, find.byKey(const Key('verify-lucia')));
      expect(tester.takeException(), isNull, reason: 'comparison');
      await tester.binding.handlePopRoute();
      await tester.pumpAndSettle();
      await settle(tester, find.byTooltip('Volver a conversaciones'));
      await settle(tester, destination('Contactos'));
      expect(tester.takeException(), isNull, reason: 'contacts');
      await settle(tester, find.byKey(const Key('contact-b')));
      expect(find.byType(ContactEditorPage), findsOneWidget);
      expect(tester.takeException(), isNull, reason: 'contact details');
      await back(tester);
      await settle(tester, destination('Ajustes'));
      expect(tester.takeException(), isNull, reason: 'settings');
      final appearance = find.byKey(const Key('open-appearance'));
      await tester.scrollUntilVisible(appearance, 100);
      await settle(tester, appearance);
      expect(tester.takeException(), isNull, reason: 'appearance');
    });
  });

  testWidgets('what waits takes no room from a phone with its keyboard open', (
    tester,
  ) async {
    await openRich(tester, profile: CutProfile());
    await settle(tester, find.byKey(const Key('conversation-g')));
    final notices = [
      find.byKey(const Key('messages-waiting')),
      find.byKey(const Key('device-full')),
    ];
    for (final notice in notices) {
      expect(notice, findsOneWidget);
    }
    final page = find.byType(ConversationsPage);
    await tester.widget<ConversationsPage>(page).controller.sync();
    tester.view.viewInsets = const FakeViewPadding(bottom: 300);
    addTearDown(tester.view.resetViewInsets);
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('conversation-offline')), findsOneWidget);
    expect(tester.takeException(), isNull);
    // It scrolls with the messages, where they will appear.
    final history = find.byKey(const ValueKey('history-g'));
    for (final notice in notices) {
      expect(find.descendant(of: history, matching: notice), findsOneWidget);
    }
  });

  testWidgets('every chat is within reach under the notices', (tester) async {
    final rows = [
      for (final id in ['a', 'b', 'g']) chatWith(id, [peer('lucia', 'Lucía')]),
    ];
    for (final (size, scale, keyboard) in [
      (phone, 2.0, 0.0),
      (const Size(360, 640), 1.3, 0.0),
      (const Size(360, 640), 1.0, 260.0),
    ]) {
      final profile = AbandonedProfile(rows, [message('a', at)]);
      profile.syncResult = synced(
        blocked: profile.syncResult.blocked,
        failed: ['key-packages'],
      );
      tester.platformDispatcher.textScaleFactorTestValue = scale;
      addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
      await openRich(tester, profile: profile);
      tester.view.physicalSize = size;
      tester.view.viewInsets = FakeViewPadding(bottom: keyboard);
      addTearDown(tester.view.resetViewInsets);
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('own-device-full')), findsOneWidget);
      expect(tester.takeException(), isNull, reason: '$size $scale');
      final chat = find.byKey(const Key('conversation-g'));
      final list = find.byType(CustomScrollView);
      await tester.scrollUntilVisible(
        chat,
        100,
        scrollable: find.descendant(
          of: list,
          matching: find.byType(Scrollable),
        ),
      );
      await settle(tester, chat);
      expect(find.text('text a'), findsOneWidget);
      expect(tester.takeException(), isNull, reason: '$size $scale');
      await tester.pumpWidget(const SizedBox());
    }
  });

  testWidgets('a search and a screen reader find the chats, not the notices', (
    tester,
  ) async {
    final semantics = tester.ensureSemantics();
    final rows = [
      for (var n = 0; n < 30; n++) chatWith('$n', [peer('p$n', 'Persona $n')]),
    ];
    await openRich(tester, profile: AbandonedProfile(rows, const []));
    final notice = find.byKey(const Key('own-device-full'));
    expect(notice, findsOneWidget);
    final list = find.descendant(
      of: find.byType(CustomScrollView),
      matching: find.byType(Scrollable),
    );
    SemanticsNode? positioned;
    void visit(SemanticsNode node) {
      if (node.getSemanticsData().scrollChildCount != null) positioned = node;
      node.visitChildren((child) {
        visit(child);
        return true;
      });
    }

    visit(tester.getSemantics(list));
    expect(positioned?.getSemanticsData().scrollChildCount, 30);
    await tester.enterText(find.byKey(const Key('chat-search')), 'Persona 29');
    await tester.pumpAndSettle();
    expect(notice, findsNothing);
    expect(find.byKey(const Key('conversation-29')), findsOneWidget);
    await tester.enterText(find.byKey(const Key('chat-search')), '');
    await tester.pumpAndSettle();
    expect(notice, findsOneWidget);
    semantics.dispose();
  });

  testWidgets('main phone screens meet the tap target and label guidelines', (
    tester,
  ) async {
    final semantics = tester.ensureSemantics();
    await openRich(tester);
    Future<void> check(String screen) async {
      await expectLater(
        tester,
        meetsGuideline(androidTapTargetGuideline),
        reason: screen,
      );
      await expectLater(
        tester,
        meetsGuideline(labeledTapTargetGuideline),
        reason: screen,
      );
    }

    await check('chat list');
    await settle(tester, find.byKey(const Key('conversation-g')));
    await check('conversation');
    await settle(tester, find.byTooltip('Volver a conversaciones'));
    await settle(tester, destination('Contactos'));
    await check('contacts');
    await settle(tester, destination('Ajustes'));
    await check('settings');
    final appearance = find.byKey(const Key('open-appearance'));
    await tester.scrollUntilVisible(appearance, 100);
    await settle(tester, appearance);
    await check('appearance');
    semantics.dispose();
  });
}
