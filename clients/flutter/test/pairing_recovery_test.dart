import 'dart:async';

import 'package:arveil/main.dart';
import 'package:arveil/src/kit_files.dart';
import 'package:arveil/src/profile_session.dart';
import 'package:arveil/src/rust/api/profile.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

import 'widget_test.dart'
    show FakeProfile, destination, home, openSetting, openSettings, relay;

const secret = 'TEST-ONLY-RECOVERY-SECRET';
const sas = '123456';
const linkText = 'https://arveil.kaicorplabs.com/link#fixture';
PairingView pairing({String? comparison, bool expired = false}) => PairingView(
  link: false,
  sessionId: Uint8List.fromList([1, 2, 3]),
  code: 'arveil-pair:v1:fixture',
  expiresAt: BigInt.from(DateTime.now().millisecondsSinceEpoch ~/ 1000 + 300),
  verificationCode: comparison,
  committing: false,
  expired: expired,
);

class RecoveryProfile extends FakeProfile {
  int restores = 0;
  int resumes = 0;
  int confirmations = 0;
  int cancellations = 0;
  int begins = 0;
  int waits = 0;
  Object? beginFailure;
  Completer<void>? wait;
  void ready({bool admin = true}) {
    state = SetupView(
      stage: SetupStage.ready,
      administrator: admin,
      recoveryWarning: false,
      kitStale: false,
      bootstrap: relay,
    );
  }

  void pendingPair({String? comparison, bool expired = false}) {
    state = SetupView(
      stage: SetupStage.linkedDevice,
      administrator: false,
      recoveryWarning: false,
      kitStale: false,
      bootstrap: relay,
      pairing: pairing(comparison: comparison, expired: expired),
    );
  }

  @override
  Future<KitView> exportKit() async =>
      KitView(encrypted: Uint8List.fromList([1, 2, 3]), secret: secret);
  int kitConfirmations = 0;
  @override
  Future<void> confirmKitSaved() async {
    kitConfirmations++;
    state = SetupView(
      stage: SetupStage.ready,
      administrator: true,
      recoveryWarning: false,
      kitSavedAt: 1790000000,
      kitStale: false,
      bootstrap: relay,
    );
  }

  @override
  Future<void> restoreKit({
    required String bootstrap,
    required List<int> encrypted,
    required String secret,
  }) async {
    expect(bootstrap, relay);
    expect(encrypted, [1, 2, 3]);
    expect(secret, 'TEST-ONLY-RECOVERY-SECRET');
    restores++;
    state = const SetupView(
      stage: SetupStage.recovering,
      administrator: true,
      recoveryWarning: false,
      kitStale: false,
      bootstrap: relay,
    );
    throw const CommandError.transport(
      operation: 'restore',
      reason: 'PRIVATE_DIAGNOSTIC',
    );
  }

  @override
  Future<void> resumeRecovery() async {
    resumes++;
    ready();
  }

  @override
  Future<void> confirmPairing({
    required String bootstrap,
    required List<int> sessionId,
    required String verificationCode,
  }) async {
    confirmations++;
    if (verificationCode != sas) {
      throw const CommandError.domain(
        operation: 'confirm',
        reason: 'PRIVATE_DIAGNOSTIC',
      );
    }
    ready(admin: false);
  }

  @override
  Future<void> beginPairing({required String bootstrap}) async {
    begins++;
    if (beginFailure case final failure?) throw failure;
  }

  @override
  Future<void> awaitPairing({
    required String bootstrap,
    required PairingView session,
  }) async {
    waits++;
    await wait?.future;
  }

  // ADR-012 §3, both sides.
  int offers = 0;
  int offerLifetime = 600;
  final answers = <bool>[];
  Completer<LinkRequestView>? asked;
  final joins = <(String, bool)>[];
  Completer<bool>? joined;
  final progress = StreamController<ProgressView>.broadcast();

  @override
  Future<LinkOfferView> offerLink() async {
    offers++;
    return LinkOfferView(
      pairId: Uint8List.fromList([7, 7]),
      link: linkText,
      expiresAt: BigInt.from(
        DateTime.now().millisecondsSinceEpoch ~/ 1000 + offerLifetime,
      ),
    );
  }

  @override
  Future<LinkRequestView> awaitLinkRequest({required List<int> pairId}) =>
      (asked ??= Completer<LinkRequestView>()).future;

  @override
  Future<void> answerLink({
    required List<int> pairId,
    required bool approve,
  }) async {
    answers.add(approve);
  }

  @override
  Future<QrView?> qrCode({required String text}) async =>
      QrView(width: 2, modules: Uint8List.fromList([1, 0, 0, 1]));

  @override
  Future<CardView> readCard({required String text}) async {
    if (text == linkText) {
      return CardView.link(server: 'wss://x', expiresAt: BigInt.zero);
    }
    throw CardProblem.notALink;
  }

  @override
  Future<bool> joinLink({
    required String text,
    String? description,
    required bool scanned,
  }) async {
    joins.add((text, scanned));
    return (joined ??= Completer<bool>()).future;
  }

  @override
  BigInt startWatching() => BigInt.one;

  @override
  Stream<ProgressView> watch({required BigInt generation}) => progress.stream;

  @override
  void stopWatching({required BigInt generation}) {}

  @override
  BigInt startActivity() => BigInt.one;

  @override
  Stream<ActivityView> watchActivity({required BigInt generation}) =>
      const Stream.empty();

  @override
  void stopActivity({required BigInt generation}) {}

  @override
  Future<bool> cancelPairing({required List<int> sessionId}) async {
    cancellations++;
    state = const SetupView(
      stage: SetupStage.linkedDevice,
      administrator: false,
      recoveryWarning: false,
      kitStale: false,
      bootstrap: relay,
    );
    wait?.completeError(
      const CommandError.domain(operation: 'wait', reason: 'cancelled'),
    );
    return true;
  }
}

class MemoryKitFiles extends KitFiles {
  bool saved = false;
  Completer<bool>? saving;
  @override
  Future<bool> save(List<int> encrypted) async {
    expect(encrypted, [1, 2, 3]);
    return saving == null ? saved : await saving!.future;
  }

  @override
  Future<Uint8List?> open() async => Uint8List.fromList([1, 2, 3]);
}

void main() {
  Future<ProfileSession> open(
    WidgetTester tester,
    RecoveryProfile profile, {
    KitFiles files = const KitFiles(),
    bool settle = true,
  }) async {
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    tester.view.physicalSize = const Size(1200, 1800);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);
    final session = ProfileSession(opener: () async => profile);
    addTearDown(session.dispose);
    await tester.pumpWidget(ArveilApp(session: session, kitFiles: files));
    await tester.tap(find.text('Abrir perfil'));
    if (settle) {
      await tester.pumpAndSettle();
    } else {
      // A wait that starts by itself keeps a progress indicator running.
      for (var i = 0; i < 5; i++) {
        await tester.pump(const Duration(milliseconds: 100));
      }
    }
    return session;
  }

  Future<void> leaveAndReturn(WidgetTester tester) async {
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    await tester.pumpAndSettle();
    expect(find.text(secret), findsNothing);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pumpAndSettle();
    expect(find.text(secret), findsNothing);
  }

  const question = 'La clave ya no se muestra. ¿La guardaste?';

  testWidgets('a kit is confirmed after leaving for a password manager', (
    tester,
  ) async {
    final profile = RecoveryProfile()..ready();
    final files = MemoryKitFiles()..saved = true;
    await open(tester, profile, files: files);
    await openSetting(tester, 'open-kit');
    await tester.tap(find.text('Guardar kit cifrado'));
    await tester.pumpAndSettle();
    expect(find.text(secret), findsOneWidget);
    expect(find.text(question), findsNothing);
    await leaveAndReturn(tester);
    expect(find.text(question), findsOneWidget);
    expect(
      find.textContaining('Nombre propuesto: arveil-identity.age'),
      findsOneWidget,
    );
    expect(
      find.text('Solo sirven juntos el último archivo y su clave.'),
      findsOneWidget,
    );
    expect(profile.kitConfirmations, 0);
    await tester.tap(find.text('Sí, la guardé'));
    await tester.pumpAndSettle();
    expect(profile.kitConfirmations, 1);
    expect(find.text(question), findsNothing);
    expect(find.textContaining('Kit y clave guardados'), findsOneWidget);
  });

  testWidgets('a cancelled save reveals no key and asks for no confirmation', (
    tester,
  ) async {
    final profile = RecoveryProfile()..ready();
    final files = MemoryKitFiles();
    await open(tester, profile, files: files);
    await openSetting(tester, 'open-kit');
    await tester.tap(find.text('Guardar kit cifrado'));
    await tester.pumpAndSettle();
    await leaveAndReturn(tester);
    expect(find.text(question), findsNothing);
    // Nor does a cancelled second kit keep the question about the first.
    files.saved = true;
    await tester.tap(find.text('Guardar kit cifrado'));
    await tester.pumpAndSettle();
    await leaveAndReturn(tester);
    files.saved = false;
    await tester.tap(find.text('No: crear otro kit'));
    await tester.pumpAndSettle();
    expect(find.text(question), findsNothing);
    expect(profile.kitConfirmations, 0);
    await tester.tap(find.text('Posponer el kit'));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('kit-deferred-warning')), findsOneWidget);
  });

  testWidgets('the key is copied as a secret, or as text without the channel', (
    tester,
  ) async {
    const share = MethodChannel('io.github.ulzuhan.arveil/share');
    final messenger = tester.binding.defaultBinaryMessenger;
    final calls = <(String, Object?)>[];
    void answer(MethodChannel channel, Object? Function(MethodCall) reply) {
      messenger.setMockMethodCallHandler(channel, (call) async => reply(call));
      addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
    }

    answer(SystemChannels.platform, (call) {
      if (call.method == 'Clipboard.setData') {
        calls.add(('clipboard', (call.arguments as Map)['text']));
      }
      return null;
    });
    answer(share, (_) => throw MissingPluginException());
    await open(
      tester,
      RecoveryProfile()..ready(),
      files: MemoryKitFiles()..saved = true,
    );
    await openSetting(tester, 'open-kit');
    await tester.tap(find.text('Guardar kit cifrado'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Copiar clave'));
    await tester.pumpAndSettle();
    expect(calls, [('clipboard', secret)]);
    expect(find.text('Clave copiada'), findsOneWidget);

    calls.clear();
    answer(share, (call) {
      calls.add((call.method, (call.arguments as Map)['text']));
      return true;
    });
    await tester.tap(find.text('Copiar clave'));
    await tester.pumpAndSettle();
    expect(calls, [('secret', secret)]);
  });
  testWidgets(
    'confirming the saved key records the kit and ends the reminder',
    (tester) async {
      final profile = RecoveryProfile()..ready();
      final files = MemoryKitFiles()..saved = true;
      await open(tester, profile, files: files);
      expect(find.byKey(const Key('kit-reminder')), findsOneWidget);
      // The reminder leads to the kit screen.
      await tester.tap(find.text('Guardar kit'));
      await tester.pumpAndSettle();
      expect(find.text('Guardar kit cifrado').hitTestable(), findsOneWidget);
      await tester.tap(find.text('Guardar kit cifrado'));
      await tester.pumpAndSettle();
      expect(profile.kitConfirmations, 0, reason: 'a saved file is not enough');
      await tester.ensureVisible(
        find.text('He guardado la clave por separado'),
      );
      await tester.tap(find.text('He guardado la clave por separado'));
      await tester.pumpAndSettle();
      expect(profile.kitConfirmations, 1);
      await tester.tap(find.byType(BackButton));
      await tester.pumpAndSettle();
      await tester.tap(destination('Chats'));
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('kit-reminder')), findsNothing);
    },
  );

  testWidgets('a stale kit is asked for again, and later hides it for now', (
    tester,
  ) async {
    final profile = RecoveryProfile()
      ..state = SetupView(
        stage: SetupStage.ready,
        administrator: true,
        recoveryWarning: false,
        kitSavedAt: 1790000000,
        kitStale: true,
        bootstrap: relay,
      );
    await open(tester, profile);
    expect(
      find.textContaining('cambiaron después de guardar el kit'),
      findsOneWidget,
    );
    await tester.tap(find.text('Más tarde'));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('kit-reminder')), findsNothing);
  });

  testWidgets('a linked device is not asked for a kit it cannot export', (
    tester,
  ) async {
    await open(tester, RecoveryProfile()..ready(admin: false));
    expect(find.byKey(const Key('kit-reminder')), findsNothing);
  });

  testWidgets('a background save needs an explicit foreground key reveal', (
    tester,
  ) async {
    final profile = RecoveryProfile()..ready();
    final files = MemoryKitFiles()..saving = Completer<bool>();
    await open(tester, profile, files: files);
    await openSetting(tester, 'open-kit');
    await tester.tap(find.text('Guardar kit cifrado'));
    await tester.pump();
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    files.saving!.complete(true);
    await tester.pumpAndSettle();
    expect(find.text(secret), findsNothing);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pumpAndSettle();
    expect(find.text(secret), findsNothing);
    await tester.tap(find.text('Mostrar clave del kit guardado'));
    await tester.pumpAndSettle();
    expect(find.text(secret), findsOneWidget);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    await tester.pumpAndSettle();
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pumpAndSettle();
    expect(find.text(secret), findsNothing);
    expect(find.text('Mostrar clave del kit guardado'), findsNothing);
    expect(find.text(question), findsOneWidget);
  });

  testWidgets('a key nobody saw is not asked about', (tester) async {
    final files = MemoryKitFiles()..saving = Completer<bool>();
    await open(tester, RecoveryProfile()..ready(), files: files);
    await openSetting(tester, 'open-kit');
    await tester.tap(find.text('Guardar kit cifrado'));
    await tester.pump();
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    files.saving!.complete(true);
    await tester.pumpAndSettle();
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pumpAndSettle();
    await leaveAndReturn(tester);
    expect(find.text(question), findsNothing);
    expect(find.text('Guardar kit cifrado'), findsOneWidget);
  });

  testWidgets(
    'recovery requires consent and resumes after a lost reply without the kit',
    (tester) async {
      final profile = RecoveryProfile();
      await open(tester, profile, files: MemoryKitFiles());
      await tester.tap(find.text('Restaurar desde un kit'));
      await tester.pumpAndSettle();
      final restore = find.widgetWithText(
        FilledButton,
        'Restaurar identidad y revocar dispositivos',
      );
      expect(tester.widget<FilledButton>(restore).onPressed, isNull);
      await tester.enterText(
        find.byKey(const Key('recovery-bootstrap')),
        relay,
      );
      await tester.tap(find.text('Seleccionar kit cifrado'));
      await tester.pumpAndSettle();
      await tester.enterText(find.byKey(const Key('recovery-secret')), secret);
      await tester.tap(find.byKey(const Key('recovery-confirm')));
      await tester.pumpAndSettle();
      await tester.tap(restore);
      await tester.pumpAndSettle();
      expect(profile.restores, 1);
      expect(find.text('Continúa la recuperación'), findsOneWidget);
      expect(find.textContaining('PRIVATE_DIAGNOSTIC'), findsNothing);
      expect(find.byKey(const Key('recovery-secret')), findsNothing);
      await tester.tap(find.text('Reanudar recuperación'));
      await tester.pumpAndSettle();
      expect(profile.resumes, 1);
      // A new administration device is offered its kit, with the risk.
      expect(find.byKey(const Key('kit-offer-risk')), findsOneWidget);
      await tester.tap(find.byKey(const Key('kit-offer-later')));
      await tester.pumpAndSettle();
      expect(home, findsOneWidget);
    },
  );
  testWidgets(
    'comparison requires manually entering the code and retains a wrong-code session',
    (tester) async {
      final profile = RecoveryProfile()..pendingPair(comparison: sas);
      await open(tester, profile);
      expect(
        tester
            .widget<TextFormField>(find.byKey(const Key('pair-comparison')))
            .controller!
            .text,
        isEmpty,
      );
      await tester.enterText(
        find.byKey(const Key('pair-comparison')),
        '000000',
      );
      await tester.tap(find.text('Confirmar comparación'));
      await tester.pumpAndSettle();
      expect(find.textContaining('PRIVATE_DIAGNOSTIC'), findsNothing);
      expect(find.text('Código de comparación'), findsOneWidget);
      await tester.enterText(find.byKey(const Key('pair-comparison')), sas);
      await tester.tap(find.text('Confirmar comparación'));
      await tester.pumpAndSettle();
      expect(profile.confirmations, 2);
      expect(home, findsOneWidget);
      await openSettings(tester);
      expect(find.text('Guardar kit cifrado'), findsNothing);
      expect(
        find.textContaining('El kit de identidad se exporta'),
        findsOneWidget,
      );
    },
  );
  testWidgets('expired pairing cannot be confirmed', (tester) async {
    final profile = RecoveryProfile()
      ..pendingPair(comparison: sas, expired: true);
    await open(tester, profile);
    expect(find.text('Confirmar comparación'), findsNothing);
    await tester.tap(find.text('Cancelar vinculación'));
    await tester.pumpAndSettle();
    expect(profile.cancellations, 1);
    expect(find.byKey(const Key('pair-link')), findsOneWidget);
  });
  testWidgets('a valid code is listened for as soon as the profile opens', (
    tester,
  ) async {
    final profile = RecoveryProfile()
      ..pendingPair()
      ..wait = Completer<void>();
    final session = await open(tester, profile, settle: false);
    expect(profile.waits, 1);
    expect(session.waitingForPairing, isTrue);
    expect(
      find.text('Esperando al dispositivo administrador…'),
      findsOneWidget,
    );
    // Cancel stays available during the network wait.
    await tester.tap(find.text('Cancelar vinculación'));
    await tester.pumpAndSettle();
    expect(profile.cancellations, 1);
    expect(session.error, isNull);
    expect(session.busy, isFalse);
    expect(find.byKey(const Key('pair-link')), findsOneWidget);
  });
  testWidgets('a wait stopped while away resumes when the app comes back', (
    tester,
  ) async {
    final profile = RecoveryProfile()
      ..pendingPair()
      ..wait = Completer<void>();
    final session = await open(tester, profile, settle: false);
    expect(profile.waits, 1);
    // The system cut the network while the person was sending the code.
    profile.wait!.completeError(
      const CommandError.transport(
        operation: 'await-pairing',
        reason: 'PRIVATE_DIAGNOSTIC',
      ),
    );
    await tester.pumpAndSettle();
    expect(session.waitingForPairing, isFalse);
    expect(
      find.textContaining('el código sigue siendo válido'),
      findsOneWidget,
    );
    expect(find.text('Seguir esperando'), findsOneWidget);
    profile.wait = Completer<void>();
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pump();
    expect(profile.waits, 2);
    expect(session.waitingForPairing, isTrue);
    expect(find.text('Seguir esperando'), findsNothing);
    // The administration device answers during the resumed wait.
    profile.pendingPair(comparison: sas);
    profile.wait!.complete();
    await tester.pumpAndSettle();
    expect(session.error, isNull);
    expect(find.text('Confirmar comparación'), findsOneWidget);
    // Coming back again once the comparison arrived starts no other wait.
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pump();
    expect(profile.waits, 2);
  });
  testWidgets('Keep waiting still resumes by hand', (tester) async {
    final profile = RecoveryProfile()
      ..pendingPair()
      ..wait = Completer<void>();
    final session = await open(tester, profile, settle: false);
    profile.wait!.completeError(
      const CommandError.transport(
        operation: 'await-pairing',
        reason: 'PRIVATE_DIAGNOSTIC',
      ),
    );
    await tester.pumpAndSettle();
    expect(find.textContaining('genera otro código'), findsNothing);
    profile.wait = Completer<void>();
    await tester.tap(find.text('Seguir esperando'));
    await tester.pump();
    expect(profile.waits, 2);
    expect(session.waitingForPairing, isTrue);
    profile.wait!.complete();
    await tester.pumpAndSettle();
  });
  testWidgets('both devices copy what the other one needs', (tester) async {
    final copied = <String>[];
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      SystemChannels.platform,
      (call) async {
        if (call.method == 'Clipboard.setData') {
          copied.add((call.arguments as Map)['text'] as String);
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
    final newDevice = RecoveryProfile()
      ..pendingPair()
      ..wait = Completer<void>();
    await open(tester, newDevice, settle: false);
    await tester.tap(find.byKey(const Key('pair-copy-code')));
    await tester.pump();
    expect(copied, ['arveil-pair:v1:fixture']);
    expect(find.textContaining('Código copiado'), findsOneWidget);
    newDevice.wait!.complete();
    await tester.pumpAndSettle();

    await tester.pumpWidget(const SizedBox());
    final administration = RecoveryProfile()..ready();
    await open(tester, administration);
    await openSetting(tester, 'open-pairing');
    expect(
      find.textContaining('Vincular con mi otro dispositivo'),
      findsOneWidget,
    );
    await tester.tap(find.byKey(const Key('pair-older-admin')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('pair-copy-bootstrap')));
    await tester.pump();
    expect(copied.last, relay);
    expect(find.text('Datos del servidor copiados.'), findsOneWidget);
  });
  testWidgets('a relay limit on a new code says to wait, not to check data', (
    tester,
  ) async {
    final profile = RecoveryProfile()
      ..state = const SetupView(
        stage: SetupStage.linkedDevice,
        administrator: false,
        recoveryWarning: false,
        kitStale: false,
        bootstrap: relay,
      )
      ..beginFailure = const CommandError.quota(
        operation: 'begin-pairing',
        reason: 'relay refused (429): PRIVATE_DIAGNOSTIC',
      );
    final session = await open(tester, profile);
    await tester.tap(find.byKey(const Key('pair-older')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Generar código de vinculación'));
    await tester.pumpAndSettle();
    expect(profile.begins, 1);
    expect(
      find.textContaining(
        'limitando los intentos de vinculación desde esta red',
      ),
      findsOneWidget,
    );
    expect(find.textContaining('hasta 10'), findsOneWidget);
    expect(find.textContaining('kit más reciente'), findsNothing);
    expect(find.textContaining('PRIVATE_DIAGNOSTIC'), findsNothing);
    expect(session.busy, isFalse);
    expect(find.text('Generar código de vinculación'), findsOneWidget);
  });

  testWidgets('the device with the root shows a code and signs only on a yes', (
    tester,
  ) async {
    final semantics = tester.ensureSemantics();
    final profile = RecoveryProfile()..ready();
    await open(tester, profile);
    await openSetting(tester, 'open-pairing');
    await tester.tap(find.byKey(const Key('link-offer')));
    await tester.pump();
    await tester.pump();
    expect(profile.offers, 1);
    expect(find.byKey(const Key('link-qr')), findsOneWidget);
    expect(
      find.bySemanticsLabel('Código QR para vincular un dispositivo'),
      findsOneWidget,
    );
    expect(
      find.textContaining(RegExp(r'^Caduca en (10:00|9:5\d)\.$')),
      findsOneWidget,
    );
    // The panel reads its texts together; the countdown in whole minutes.
    expect(
      find.bySemanticsLabel(RegExp(r'\nCaduca en 10 minutos o menos\.\n')),
      findsOneWidget,
    );
    expect(find.text('Esperando al dispositivo nuevo…'), findsOneWidget);
    expect(profile.answers, isEmpty);
    profile.asked!.complete(
      LinkRequestView(
        pairId: Uint8List.fromList([7, 7]),
        verificationCode: '1234-5678',
        description: 'Pixel 8 · Android 15',
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text('¿Vincular «Pixel 8 · Android 15»?'), findsOneWidget);
    expect(find.text('1234-5678'), findsOneWidget);
    expect(profile.answers, isEmpty, reason: 'nothing signed before a yes');
    await tester.tap(find.byKey(const Key('link-approve')));
    await tester.pumpAndSettle();
    expect(profile.answers, [true]);
    expect(find.textContaining('Dispositivo vinculado'), findsOneWidget);
    semantics.dispose();
  });

  testWidgets('an expired offer hides its QR and can be replaced', (
    tester,
  ) async {
    final profile = RecoveryProfile()..ready();
    final session = await open(tester, profile);
    await openSetting(tester, 'open-pairing');
    await tester.tap(find.byKey(const Key('link-offer')));
    await tester.pump();
    await tester.pump();
    final old = session.linkOffer!;
    session.linkOffer = LinkOfferView(
      pairId: old.pairId,
      link: old.link,
      expiresAt: BigInt.zero,
    );
    profile.asked!.completeError(
      const CommandError.domain(
        operation: 'await-link-request',
        reason: 'expired',
      ),
    );
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('link-qr')), findsNothing);
    expect(find.byKey(const Key('link-copy')), findsNothing);
    expect(find.byKey(const Key('link-expired')), findsOneWidget);
    profile.asked = null;
    await tester.tap(find.byKey(const Key('link-renew')));
    await tester.pump();
    await tester.pump();
    expect(profile.offers, 2);
    expect(find.byKey(const Key('link-qr')), findsOneWidget);
    expect(profile.answers, [false]);
    profile.asked!.completeError(
      const CommandError.domain(
        operation: 'await-link-request',
        reason: 'test ended',
      ),
    );
    await tester.pumpAndSettle();
  });

  testWidgets('a device the person does not recognise is declined', (
    tester,
  ) async {
    final profile = RecoveryProfile()..ready();
    await open(tester, profile);
    await openSetting(tester, 'open-pairing');
    await tester.tap(find.byKey(const Key('link-offer')));
    await tester.pump();
    await tester.pump();
    profile.asked!.complete(
      LinkRequestView(
        pairId: Uint8List.fromList([7, 7]),
        verificationCode: '1234-5678',
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text('¿Vincular este dispositivo?'), findsOneWidget);
    await tester.tap(find.byKey(const Key('link-decline')));
    await tester.pumpAndSettle();
    expect(profile.answers, [false]);
    expect(find.text('Rechazado. No se firmó nada.'), findsOneWidget);
  });

  testWidgets(
    'a new device answers a pasted link and shows the number while it waits',
    (tester) async {
      final profile = RecoveryProfile()
        ..state = const SetupView(
          stage: SetupStage.new_,
          administrator: false,
          recoveryWarning: false,
          kitStale: false,
        );
      const device = MethodChannel('io.github.ulzuhan.arveil/updates');
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        device,
        (call) async => {'model': 'Pixel 8', 'release': '15'},
      );
      addTearDown(
        () => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
          device,
          null,
        ),
      );
      final session = await open(tester, profile);
      await tester.tap(find.byKey(const Key('entry-pairing')));
      await tester.pumpAndSettle();
      // This test host has no camera: nothing offers to scan.
      expect(find.byKey(const Key('pair-scan')), findsNothing);
      await tester.enterText(find.byKey(const Key('pair-link')), 'hola');
      await tester.tap(find.byKey(const Key('pair-use-link')));
      await tester.pumpAndSettle();
      expect(
        find.text('Pega el enlace que muestra tu otro dispositivo.'),
        findsOneWidget,
      );
      expect(profile.joins, isEmpty);
      await tester.enterText(find.byKey(const Key('pair-link')), linkText);
      await tester.tap(find.byKey(const Key('pair-use-link')));
      for (var i = 0; i < 5; i++) {
        await tester.pump(const Duration(milliseconds: 50));
      }
      expect(profile.joins, [(linkText, false)]);
      expect(find.text('Esperando a tu otro dispositivo…'), findsOneWidget);
      profile.progress.add(
        ProgressView(
          sequence: BigInt.one,
          operation: 'join-link',
          kind: const ProgressKindView.pairingVerification(
            sessionId: '0707',
            verificationCode: '1234-5678',
            confirmationRequired: true,
          ),
        ),
      );
      await tester.pump();
      expect(find.byKey(const Key('pair-join-code')), findsOneWidget);
      expect(find.text('1234-5678'), findsOneWidget);
      profile.ready(admin: false);
      profile.joined!.complete(true);
      for (var i = 0; i < 10; i++) {
        await tester.pump(const Duration(milliseconds: 100));
      }
      expect(session.joiningLink, isFalse);
      expect(home, findsOneWidget);
    },
  );
}
