import 'package:flutter/widgets.dart';

/// The key of a file that was just saved. It is in memory only while it is on
/// screen: any loss of focus discards it. Whether the person kept it is asked
/// apart, because keeping it means leaving for another app.
///
/// A native save dialog can complete before the app resumes. Keep that result
/// hidden until the user explicitly reveals it in the foreground.
class ExportSecret {
  String? visible;
  String? _pending;
  bool _awaitingResume = false;

  /// When the file was written, until the person answers for its key.
  DateTime? savedAt;

  bool get pending => _pending != null;

  /// The key was shown, is gone, and nobody has said whether it was kept.
  bool get unanswered => savedAt != null && visible == null && !pending;

  void saved(String secret, AppLifecycleState? state) {
    clear();
    savedAt = DateTime.now();
    if (state == AppLifecycleState.resumed) {
      visible = secret;
    } else {
      _pending = secret;
      _awaitingResume = true;
    }
  }

  void lifecycle(AppLifecycleState state) {
    if (state == AppLifecycleState.resumed) {
      _awaitingResume = false;
    } else if (state == AppLifecycleState.detached) {
      clear();
    } else if (!_awaitingResume) {
      // A key that was never shown cannot have been kept.
      if (pending) clear();
      visible = null;
    }
  }

  void reveal(AppLifecycleState? state) {
    if (state != AppLifecycleState.resumed) return;
    visible = _pending;
    _pending = null;
  }

  void clear() {
    visible = null;
    _pending = null;
    savedAt = null;
    _awaitingResume = false;
  }
}
