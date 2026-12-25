import 'package:flutter/material.dart';

import '../l10n/l10n.dart';
import 'share_text.dart';

/// Copies the key on screen, for a password manager.
class CopySecretButton extends StatelessWidget {
  const CopySecretButton({super.key, required this.secret});
  final String secret;

  @override
  Widget build(BuildContext context) => OutlinedButton.icon(
    onPressed: () async {
      final messenger = ScaffoldMessenger.maybeOf(context);
      final copied = context.l10n.secretCopied;
      await copySecret(secret);
      messenger?.showSnackBar(SnackBar(content: Text(copied)));
    },
    icon: const Icon(Icons.copy_outlined),
    label: Text(context.l10n.secretCopy),
  );
}
