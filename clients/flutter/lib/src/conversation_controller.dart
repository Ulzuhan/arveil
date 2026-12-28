import 'dart:async';
import 'dart:convert';

import 'package:flutter/foundation.dart';

import '../l10n/l10n.dart';
import 'attachment_files.dart';
import 'diagnostics.dart';
import 'profile_session.dart';
import 'rust/api/profile.dart';

/// What the screen can honestly say about reaching the server. Nothing
/// here promises delivery: only when this device last synced, and why the
/// last attempt did not.
enum SyncState {
  never,
  syncing,
  synced,

  /// The mailbox was read, and the server refused something else.
  incomplete,
  offline,
  refused,

  /// This device could not keep what arrived: its storage, not the server.
  localFailure,
}

/// One line about synchronization, relative to `now`.
String syncStatusText(SyncState state, DateTime? lastSynced, DateTime now) {
  final s = currentStrings;
  String since(DateTime at) {
    final minutes = now.difference(at).inMinutes;
    if (minutes < 1) return s.syncWhenNow;
    if (minutes < 60) return s.syncWhenMinutes(minutes);
    return s.syncWhenTime(clockTime(at));
  }

  final last = lastSynced == null ? '' : s.syncLastSuffix(since(lastSynced));
  return switch (state) {
    SyncState.never => s.syncNever,
    SyncState.syncing => s.syncSyncing,
    SyncState.synced => s.syncSynced(since(lastSynced ?? now)),
    SyncState.incomplete => s.syncIncomplete(last),
    SyncState.offline => s.syncOffline(last),
    SyncState.refused => s.syncRefused(last),
    SyncState.localFailure => s.syncLocalFailure(last),
  };
}

/// Ephemeral projections only; Rust owns messages, outbox and MLS state.
class ConversationController extends ChangeNotifier {
  ConversationController(this.profile, this.bootstrap);
  final Profile profile;
  final String bootstrap;
  List<ConversationView> conversations = [];

  /// Conversations started by people who are not contacts (ADR-012 §4).
  List<ConversationView> requests = [];
  List<HistoryEventView> events = [];
  String? selected;
  int? before;
  bool loading = false;
  bool loadingOlder = false;
  bool syncing = false;
  bool sending = false;
  bool creating = false;
  String? error;
  String? networkError;

  /// How the sync that left [networkError] ended: it stays while the next one
  /// runs.
  SyncState networkProblem = SyncState.offline;
  SyncState syncState = SyncState.never;

  /// Whether the last sync read the whole mailbox.
  bool get mailboxRead =>
      syncState == SyncState.synced || syncState == SyncState.incomplete;

  /// When the last sync this controller ran succeeded. Presentation only:
  /// a new screen starts without one.
  DateTime? lastSynced;

  /// Conversations with messages that this device cannot read yet, as the
  /// last whole sync found them.
  List<String> waitingIn = [];

  /// The devices that do not collect what is sent to them, as the last whole
  /// sync found them.
  List<BlockedDeviceView> blocked = [];
  String? notice;
  bool _disposed = false;
  // Null means no lifecycle state has arrived during the initial local read.
  bool? _active;
  bool _backgroundSync = false;
  bool _pageVisible = true;
  bool _windowVisible = true;
  bool get _canSync => (_active == true && _windowVisible) || _backgroundSync;
  String? get visibleGroup =>
      _active == true && _windowVisible && _pageVisible ? selected : null;
  void setWindowVisible(bool value) {
    if (_disposed || _windowVisible == value) return;
    _windowVisible = value;
    _scheduleSync();
  }

  void setPageVisible(bool value) {
    _pageVisible = value;
  }

  void setBackgroundSync(bool value) {
    if (_disposed || _backgroundSync == value) return;
    _backgroundSync = value;
    _scheduleSync();
  }

  void Function(List<ConversationView>)? onSnapshot;
  bool _syncAgain = false;
  Future<void>? _refreshWork;
  Future<void>? _syncWork;
  bool _refreshAgain = false;
  int _selection = 0;
  int _historyRead = 0;
  Timer? _timer;
  Timer? _debounce;
  Timer? _transferPoll;
  final Set<String> activeTransfers = {};
  StreamSubscription<ProgressView>? _watch;
  BigInt? _watchGeneration;
  // Activity notices from the relay (ADR-014). While subscribed, polling
  // only covers what a notice could miss; without it, it stays frequent.
  StreamSubscription<ActivityView>? _activity;
  BigInt? _activityGeneration;
  bool _listening = false;
  static const _pollAlone = Duration(seconds: 10);
  static const _pollListening = Duration(minutes: 2);

  void _changed() {
    if (!_disposed) notifyListeners();
  }

  Future<void> start({bool automatic = true}) async {
    final generation = profile.startWatching();
    _watchGeneration = generation;
    _watch = profile
        .watch(generation: generation)
        .listen(
          (_) {
            if (_disposed || !_canSync) return;
            _debounce ??= Timer(const Duration(milliseconds: 150), () {
              _debounce = null;
              unawaited(refresh());
            });
          },
          onError: (Object _) {
            // Completion queries and the foreground timer also reconcile state.
          },
        );
    await refresh();
    if (!_disposed && automatic && _active == null) setActive(true);
  }

  void setActive(bool active) {
    if (_disposed || _active == active) return;
    _active = active;
    _scheduleSync();
  }

  void _scheduleSync() {
    _timer?.cancel();
    if (_canSync) {
      unawaited(sync());
      _startPolling();
      _startActivity();
    } else {
      _stopActivity();
      _syncAgain = false;
      _debounce?.cancel();
      _debounce = null;
    }
  }

  void _startPolling() {
    _timer?.cancel();
    _timer = Timer.periodic(_listening ? _pollListening : _pollAlone, (_) {
      if (!syncing) unawaited(sync());
    });
  }

  void _setListening(bool value) {
    if (_listening == value) return;
    _listening = value;
    if (_canSync) _startPolling();
  }

  void _startActivity() {
    if (_disposed || _activity != null) return;
    try {
      final generation = profile.startActivity();
      _activityGeneration = generation;
      _activity = profile
          .watchActivity(generation: generation)
          .listen(
            (event) {
              if (_disposed) return;
              switch (event) {
                case ActivityView.listening:
                  _setListening(true);
                case ActivityView.activity:
                  if (_canSync) unawaited(sync());
                case ActivityView.disconnected:
                  _setListening(false);
              }
            },
            // The stream ends when the realm refuses the device or the
            // profile closes; polling carries on either way.
            onError: (Object _) => _activityEnded(),
            onDone: _activityEnded,
          );
    } catch (failure) {
      FailureLog.record(failure);
      _activityEnded();
    }
  }

  void _activityEnded() {
    _activity = null;
    _activityGeneration = null;
    if (!_disposed) _setListening(false);
  }

  void _stopActivity() {
    if (_activityGeneration case final generation?) {
      profile.stopActivity(generation: generation);
    }
    unawaited(_activity?.cancel());
    _activity = null;
    _activityGeneration = null;
    _listening = false;
  }

  /// Accept or decline a request. Accepting makes its sender a contact.
  Future<bool> answerRequest(String groupId, {required bool accept}) async {
    try {
      await profile.answerRequest(groupId: groupId, accept: accept);
      await refresh();
      return true;
    } catch (failure) {
      FailureLog.record(failure);
      error = failureText(failure, currentStrings.requestFailed);
      _changed();
      return false;
    }
  }

  Future<void> refresh() {
    if (_disposed) return Future.value();
    if (_refreshWork case final pending?) {
      _refreshAgain = true;
      return pending;
    }
    final work = _performRefresh();
    _refreshWork = work;
    return work.whenComplete(() => _refreshWork = null);
  }

  Future<void> _performRefresh() async {
    try {
      do {
        _refreshAgain = false;
        final rows = await profile.conversations();
        if (_disposed) return;
        // Someone who is not a contact waits apart until answered.
        conversations = [
          for (final row in rows)
            if (row.request == null) row,
        ];
        requests = [
          for (final row in rows)
            if (row.request != null) row,
        ];
        onSnapshot?.call(rows);
        await _readSelected();
        _changed();
      } while (_refreshAgain && !_disposed);
    } catch (failure) {
      FailureLog.record(failure);
      error = failureText(failure, currentStrings.chatErrorHistory);
      _changed();
    }
  }

  Future<void> select(String? group) async {
    if (_disposed) return;
    selected = group;
    _selection++;
    events = [];
    before = null;
    loadingOlder = false;
    error = null;
    loading = group != null;
    _changed();
    final version = _selection;
    try {
      await _readSelected();
    } catch (failure) {
      FailureLog.record(failure);
      if (version == _selection) {
        error = failureText(failure, currentStrings.chatErrorConversation);
      }
    } finally {
      if (version == _selection) loading = false;
      _changed();
    }
  }

  Future<void> _readSelected() async {
    final group = selected;
    if (group == null || _disposed || loadingOlder) return;
    final read = ++_historyRead;
    final version = _selection;
    final oldest = events.isEmpty ? null : events.first.cursor;
    var page = await profile.historyPage(groupId: group, limit: 50);
    final rows = [...page.events];
    // Reconcile the displayed window in bounded pages without discarding the
    // older history the user opened. Stop promptly if the screen/selection changes.
    while (oldest != null &&
        page.next != null &&
        rows.isNotEmpty &&
        rows.first.cursor > oldest &&
        !_disposed &&
        version == _selection &&
        read == _historyRead) {
      page = await profile.historyPage(
        groupId: group,
        before: page.next,
        limit: 50,
      );
      rows.insertAll(0, page.events);
    }
    if (_disposed || version != _selection || read != _historyRead) return;
    events = rows;
    before = page.next;
    _changed();
  }

  final Map<String, int> _marked = {};

  /// Called after the history is displayed. Background reads and syncs do
  /// not imply that the user saw anything. Use the cursor from that frame,
  /// since a newer message may already have arrived by the time it finishes.
  Future<void> markVisible(String group, int cursor) async {
    if (_disposed ||
        _active == false ||
        !_windowVisible ||
        !_pageVisible ||
        selected != group ||
        events.isEmpty) {
      return;
    }
    if ((_marked[group] ?? 0) >= cursor) return;
    try {
      final marker = await profile.markRead(groupId: group, cursor: cursor);
      if (_disposed) return;
      _marked[group] = marker.cursor;
      final row = conversations.where((c) => c.groupId == group).firstOrNull;
      if (row != null && row.unread != marker.unread) unawaited(refresh());
    } catch (failure) {
      FailureLog.record(failure);
      // The marker stays where it was; the next displayed frame tries again.
    }
  }

  /// Text messages of the open conversation containing [text], newest
  /// first; [before] continues a search that stopped. Null when it failed.
  Future<HistoryPageView?> searchHistory(String text, {int? before}) async {
    final group = selected;
    if (_disposed || group == null) return null;
    try {
      return await profile.searchHistory(
        groupId: group,
        text: text,
        before: before,
        limit: 50,
      );
    } catch (failure) {
      FailureLog.record(failure);
      return null;
    }
  }

  Future<void> older() async {
    if (_disposed || loadingOlder || before == null || selected == null) return;
    final version = _selection;
    _historyRead++;
    final cursor = before!;
    loadingOlder = true;
    _changed();
    try {
      final page = await profile.historyPage(
        groupId: selected!,
        before: cursor,
        limit: 50,
      );
      if (_disposed || version != _selection) return;
      final merged = {
        for (final e in page.events) e.eventId: e,
        for (final e in events) e.eventId: e,
      };
      events = merged.values.toList()
        ..sort((a, b) => a.cursor.compareTo(b.cursor));
      before = page.next;
    } catch (failure) {
      FailureLog.record(failure);
      if (version == _selection) {
        error = failureText(failure, currentStrings.chatErrorOlder);
      }
    } finally {
      if (version == _selection) loadingOlder = false;
      _changed();
    }
  }

  Future<void> sync() {
    if (_disposed) return Future.value();
    if (_syncWork case final pending?) {
      _syncAgain = true;
      return pending;
    }
    final work = _performSync();
    _syncWork = work;
    return work.whenComplete(() => _syncWork = null);
  }

  Future<void> _performSync() async {
    syncing = true;
    syncState = SyncState.syncing;
    _changed();
    var more = false;
    try {
      do {
        _syncAgain = more = false;
        try {
          final result = await profile.sync_(bootstrap: bootstrap);
          MailLog.record(result);
          if (_disposed) return;
          networkError = null;
          more = result.more;
          if (more) {
            // The server answered, and the next round goes on reading.
            syncState = SyncState.syncing;
          } else {
            lastSynced = DateTime.now();
            syncState = SyncState.synced;
            waitingIn = result.waitingIn;
            blocked = result.blocked;
            if (result.failed.isNotEmpty) {
              result.failed.forEach(FailureLog.recordRefused);
              syncState = networkProblem = SyncState.incomplete;
              networkError = currentStrings.chatSyncIncomplete;
            }
          }
        } catch (failure) {
          FailureLog.record(failure);
          // Only a transport failure means the server was not reached, and
          // a failure to save is this device's; any other typed refusal came
          // from a server that answered.
          final (state, message) = switch (failure) {
            CommandError_Transport() => (
              SyncState.offline,
              currentStrings.chatSyncPending,
            ),
            CommandError_Storage() ||
            CommandError_FileSystem() ||
            CommandError_NoSpace() => (
              SyncState.localFailure,
              describeFailure(failure),
            ),
            _ => (SyncState.refused, currentStrings.chatSyncRefused),
          };
          syncState = networkProblem = state;
          networkError = message;
          _syncAgain = false;
        }
        await refresh();
      } while ((more || _syncAgain) && !_disposed);
    } finally {
      syncing = false;
      _changed();
    }
  }

  Future<bool> send(String text) async {
    final group = selected;
    if (_disposed || sending || group == null) return false;
    if (text.trim().isEmpty || utf8.encode(text).length > 32768) {
      error = currentStrings.chatMessageTooLong;
      _changed();
      return false;
    }
    sending = true;
    error = null;
    _changed();
    try {
      final result = await profile.queueMessage(groupId: group, text: text);
      // Acceptance comes only from the durable receipt, never a UI insertion.
      notice = result.warning == null
          ? null
          : currentStrings.chatSavedRetrySync;
      unawaited(refresh());
      unawaited(sync());
      return true;
    } catch (failure) {
      FailureLog.record(failure);
      error = failureText(failure, currentStrings.chatSaveUnconfirmed);
      return false;
    } finally {
      sending = false;
      _changed();
    }
  }

  Future<bool> queueAttachment(String group, PickedAttachment file) async {
    if (_disposed || file.bytes.length > maximumAttachmentBytes) return false;
    try {
      final id = await profile.queueAttachment(
        groupId: group,
        name: file.name,
        bytes: file.bytes,
      );
      unawaited(refresh());
      unawaited(resumeAttachment(group, id));
      return true;
    } catch (failure) {
      FailureLog.record(failure);
      error = failureText(failure, currentStrings.chatFileSaveUnconfirmed);
      _changed();
      return false;
    }
  }

  Future<void> resumeAttachment(String group, String id) async {
    if (_disposed || !activeTransfers.add(id)) return;
    error = null;
    _transferPoll ??= Timer.periodic(const Duration(seconds: 1), (_) {
      if (_active == true) unawaited(refresh());
    });
    _changed();
    try {
      await profile.resumeAttachment(
        bootstrap: bootstrap,
        groupId: group,
        eventId: id,
      );
    } catch (failure) {
      FailureLog.record(failure);
      error = failureText(failure, currentStrings.chatTransferIncomplete);
    } finally {
      activeTransfers.remove(id);
      if (activeTransfers.isEmpty) {
        _transferPoll?.cancel();
        _transferPoll = null;
      }
      await refresh();
      _changed();
    }
  }

  Future<void> cancelAttachment(String group, String id) async {
    try {
      await profile.cancelAttachment(groupId: group, eventId: id);
      error = null;
    } catch (failure) {
      FailureLog.record(failure);
      error = failureText(failure, currentStrings.chatCancelFailed);
    }
    await refresh();
    _changed();
  }

  /// Creates a conversation from pasted routes. [numbers] has one entry per
  /// route: the safety number compared with that person, or null when it
  /// was not compared yet, which leaves them unverified.
  Future<String?> create(List<String> routes, List<String?> numbers) => _create(
    () => profile.createConversation(
      bootstrap: bootstrap,
      routes: routes,
      safetyNumbers: numbers,
    ),
  );

  Future<String?> createSaved(List<SavedRecipientView> recipients) => _create(
    () => profile.createContactConversation(
      bootstrap: bootstrap,
      recipients: recipients,
    ),
  );

  /// Verifies another person after the two compared [safetyNumber] and
  /// saw it match. Whether it was saved.
  Future<bool> verify(String identity, String safetyNumber) async {
    try {
      await profile.verifyContact(
        identityId: identity,
        safetyNumber: safetyNumber,
      );
    } catch (failure) {
      FailureLog.record(failure);
      return false;
    }
    await refresh();
    return true;
  }

  Future<String?> _create(Future<ChatMutationView> Function() operation) async {
    if (_disposed || creating) return null;
    creating = true;
    error = null;
    _changed();
    try {
      final result = await operation();
      if (_disposed) return null;
      notice = result.warning == null
          ? null
          : currentStrings.chatCreatedSyncPending;
      await refresh();
      await select(result.groupId);
      return result.groupId;
    } catch (failure) {
      FailureLog.record(failure);
      error = failureText(failure, currentStrings.chatCreateUnconfirmed);
      return null;
    } finally {
      creating = false;
      _changed();
    }
  }

  @override
  void dispose() {
    _disposed = true;
    _timer?.cancel();
    _debounce?.cancel();
    _transferPoll?.cancel();
    if (_watchGeneration case final generation?) {
      profile.stopWatching(generation: generation);
    }
    unawaited(_watch?.cancel());
    _stopActivity();
    super.dispose();
  }
}
