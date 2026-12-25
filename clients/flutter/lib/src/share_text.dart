import 'package:flutter/services.dart';

const _share = MethodChannel('io.github.ulzuhan.arveil/share');

/// Hand text to the system's share sheet. Returns false when this platform
/// has none, so the caller can copy it instead.
Future<bool> shareText(String text) async {
  try {
    return await _share.invokeMethod<bool>('text', {'text': text}) ?? false;
  } catch (_) {
    return false;
  }
}

/// Copy a key on the person's request, marked so that the system neither
/// previews it nor keeps it in a clipboard history where it can avoid it.
Future<void> copySecret(String secret) async {
  try {
    if (await _share.invokeMethod<bool>('secret', {'text': secret}) ?? false) {
      return;
    }
  } catch (_) {
    // A platform without the channel still copies.
  }
  await Clipboard.setData(ClipboardData(text: secret));
}
