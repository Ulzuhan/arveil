import 'dart:convert';
import 'dart:io';

import 'package:arveil/l10n/l10n.dart';
import 'package:arveil/main.dart';
import 'package:arveil/src/conversation_controller.dart';
import 'package:arveil/src/conversations_page.dart';
import 'package:arveil/src/profile_session.dart';
import 'package:arveil/src/rust/api/profile.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'widget_test.dart' show FakeProfile;

// English runs in its own file: [currentStrings] is process-wide, and the
// other tests read the Spanish interface.

Map<String, Object?> _arb(String language) =>
    jsonDecode(File('lib/l10n/app_$language.arb').readAsStringSync())
        as Map<String, Object?>;

Map<String, Set<String>> _messages(Map<String, Object?> arb) => {
  for (final MapEntry(:key, :value) in arb.entries)
    if (!key.startsWith('@'))
      key: {
        for (final m in RegExp(r'\{(\w+)[,}]').allMatches(value! as String))
          m.group(1)!,
      },
};

void main() {
  test('both languages carry every message with the same placeholders', () {
    final es = _messages(_arb('es'));
    final en = _messages(_arb('en'));
    expect(en.keys.toSet(), es.keys.toSet());
    for (final key in es.keys) {
      expect(en[key], es[key], reason: key);
    }
  });

  test('English only when the system prefers it; Spanish otherwise', () {
    const supported = AppLocalizations.supportedLocales;
    Locale pick(List<Locale>? preferred) => resolveLocale(preferred, supported);
    expect(pick(const [Locale('en', 'US')]), const Locale('en'));
    expect(pick(const [Locale('fr'), Locale('en', 'GB')]), const Locale('en'));
    expect(pick(const [Locale('es', 'MX')]), const Locale('es'));
    expect(pick(const [Locale('ca', 'ES')]), const Locale('es'));
    expect(pick(const [Locale('de')]), const Locale('es'));
    expect(pick(null), const Locale('es'));
  });

  testWidgets('an English system gets the whole interface in English', (
    tester,
  ) async {
    tester.platformDispatcher.localesTestValue = const [Locale('en', 'US')];
    addTearDown(tester.platformDispatcher.clearLocalesTestValue);
    tester.view.physicalSize = const Size(1200, 1800);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);
    final session = ProfileSession(opener: () async => FakeProfile());
    addTearDown(session.dispose);
    await tester.pumpWidget(ArveilApp(session: session));
    expect(find.text('Open profile'), findsOneWidget);
    await tester.tap(find.text('Open profile'));
    await tester.pumpAndSettle();
    expect(find.text('How do you want to start?'), findsOneWidget);
    await tester.tap(find.text('Join with an invitation'));
    await tester.pumpAndSettle();
    expect(find.text('Review invitation'), findsOneWidget);
    await tester.tap(find.text('I have details from an older invitation'));
    await tester.pumpAndSettle();
    expect(find.text('Step 1 of 2'), findsOneWidget);
    await tester.tap(find.text('Next'));
    await tester.pumpAndSettle();
    expect(
      find.text('Paste the invitation link or the complete server details.'),
      findsOneWidget,
    );

    // Code outside the widget tree follows the same language.
    expect(currentStrings.localeName, 'en');
    expect(
      syncStatusText(SyncState.never, null, DateTime(2026, 9, 25)),
      'Not synced yet',
    );
    expect(
      noticeText(null, const NoticeView.devicesChanged(added: 2, removed: 1)),
      'A contact added 2 devices and removed a device.',
    );
    expect(
      noticeText('Lucía', const NoticeView.outOfSync()),
      'Messages from Lucía in this conversation were lost. If new ones do not '
      'arrive, start another conversation with them.',
    );
    expect(
      describeFailure(
        const CommandError.quota(operation: 'begin-pairing', reason: ''),
      ),
      contains('from this network'),
    );
    // Dates name the month, so they read one way only; the clock is the
    // system's. Local times built from their parts: no time zone changes
    // the result.
    final at = DateTime(2026, 9, 25, 18, 4).millisecondsSinceEpoch ~/ 1000;
    final nextDay = DateTime(2026, 9, 26, 9);
    expect(recordedTime(at, now: nextDay), 'Sep 25, 2026 18:04');
    tester.platformDispatcher.alwaysUse24HourFormatTestValue = false;
    addTearDown(
      () => tester.platformDispatcher.alwaysUse24HourFormatTestValue = true,
    );
    expect(recordedTime(at, now: nextDay), 'Sep 25, 2026 6:04\u00a0PM');
    expect(listTime(at, now: DateTime(2026, 9, 25, 23)), '6:04\u00a0PM');
    expect(listTime(at, now: nextDay), 'Yesterday');
    expect(listTime(at, now: DateTime(2026, 10, 1)), 'Sep 25, 2026');
    expect(clockTime(DateTime(2026, 1, 2, 0, 15)), '12:15\u00a0AM');
    expect(shortDate(currentStrings, DateTime(2026, 12, 3)), 'Dec 3, 2026');
  });
}
