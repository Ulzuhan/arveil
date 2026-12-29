// ignore: unused_import
import 'package:intl/intl.dart' as intl;
import 'app_localizations.dart';

// ignore_for_file: type=lint

/// The translations for English (`en`).
class AppLocalizationsEn extends AppLocalizations {
  AppLocalizationsEn([String locale = 'en']) : super(locale);

  @override
  String get appTitle => 'Arveil';

  @override
  String get notificationsTitle => 'Notifications';

  @override
  String get notificationsExplanation =>
      'Receive generic alerts for new messages while your profile is open. Names and message content are not shown in notifications.';

  @override
  String get notificationsEnable => 'Show notifications on this Mac';

  @override
  String get notificationsBackground => 'Keep Arveil running in the background';

  @override
  String get notificationsBackgroundDetail =>
      'Closing the window keeps your profile open and syncs every ten seconds. Reopen Arveil or quit from the menu bar.';

  @override
  String get notificationsLimits =>
      'Quitting Arveil, closing your profile or putting the Mac to sleep stops these alerts. Messages sync again when you return. Focus and your system settings can silence alerts.';

  @override
  String get notificationsDenied =>
      'Notifications are not allowed. Enable Arveil in System Settings → Notifications, then turn this option on again.';

  @override
  String get notificationsUnavailable =>
      'Notifications could not be prepared. Check system permissions and Keychain access, then try again. Your messages remain in Arveil.';

  @override
  String get notificationsNewActivity =>
      'You have new messages. Open Arveil to read them.';

  @override
  String get notificationsOpenApp => 'Open Arveil';

  @override
  String get notificationsQuitApp => 'Quit Arveil';

  @override
  String get attachmentOpen => 'Open';

  @override
  String get attachmentOpenExternal => 'Open with…';

  @override
  String get attachmentOpenWarning =>
      'The selected app will receive a decrypted copy and may keep or back it up. Arveil keeps its temporary copy for about one hour while running and cleans expired copies on the next launch.';

  @override
  String get attachmentNoViewer =>
      'No compatible app could open this file. You can save a copy instead.';

  @override
  String get attachmentOpenFailed =>
      'The file could not be opened. Check that it has finished downloading and try again.';

  @override
  String get attachmentPreviewFailed =>
      'This image could not be previewed or exceeds the preview size limit.';

  @override
  String get attachmentExternalPreview =>
      'Open this file in a compatible app, without looking for it in Downloads.';

  @override
  String get navChats => 'Chats';

  @override
  String get navContacts => 'Contacts';

  @override
  String get navSettings => 'Settings';

  @override
  String get updatesTitle => 'Updates';

  @override
  String get updatesExplanation =>
      'Update Arveil while keeping your profile and conversations. Android will ask you to confirm installation; do not uninstall the app.';

  @override
  String get updatesPrivacy =>
      'Checks contact this distribution’s update service independently of your server. That service sees your IP address and the time, but receives neither your identity nor your installed version. Downloads contact the APK host.';

  @override
  String get updatesUnconfigured =>
      'This build has no update channel configured. Get the next version from the distributor who provided your app and install it over this one.';

  @override
  String get updatesAutomatic => 'Check when opening the app';

  @override
  String get updatesAutomaticDetail =>
      'At most once a day. Initially off; never installs on its own.';

  @override
  String get updatesCheck => 'Check for updates';

  @override
  String get updatesChecking => 'Checking for updates…';

  @override
  String get updatesCurrent => 'There is no newer version on this channel.';

  @override
  String get updatesAvailable => 'An Arveil update is available';

  @override
  String get updatesView => 'View';

  @override
  String get updatesIncompatible =>
      'A newer version is available, but it is not compatible with this device.';

  @override
  String updatesVersion(String version) {
    return 'Arveil $version';
  }

  @override
  String updatesSize(String size) {
    return 'Download: $size MiB';
  }

  @override
  String get updatesDownload => 'Download update';

  @override
  String get updatesDownloading => 'Downloading and verifying…';

  @override
  String get updatesCancelDownload => 'Cancel download';

  @override
  String get updatesReady =>
      'Download verified. You can continue to the Android installer.';

  @override
  String get updatesPermission =>
      'Android needs you to allow Arveil to install updates. Enable the permission, return here and press “Install update”.';

  @override
  String get updatesAllowInstall => 'Open Android permission';

  @override
  String get updatesInstall => 'Install update';

  @override
  String get updatesInstalling =>
      'Confirm the update in Android. The app will close when it updates.';

  @override
  String get updatesCancelled => 'Installation cancelled. You can try again.';

  @override
  String get updatesErrorSignature =>
      'The update announcement could not be verified. No package has been accepted.';

  @override
  String get updatesErrorExpired =>
      'This offer has expired. Check for updates again.';

  @override
  String updatesNotRenewed(String date) {
    return 'Whoever distributes Arveil has not renewed the update announcement, which expired on $date.';
  }

  @override
  String updatesNotRenewedDetail(String today) {
    return 'The app keeps working. You can see whether there is a new version on the releases page. For this device today is $today: if that is wrong, correct the date and check again.';
  }

  @override
  String updatesClockBehind(String today) {
    return 'The app keeps working. This device says that today is $today, before this version of Arveil was made: correct the date and check again.';
  }

  @override
  String get updatesReleases => 'See Arveil\'s releases';

  @override
  String updatesLastSuccess(String date) {
    return 'Last successful check: $date';
  }

  @override
  String updatesStalled(String date) {
    return 'Cannot be checked since $date';
  }

  @override
  String get updatesErrorRollback =>
      'The service returned an older or conflicting announcement. It was rejected.';

  @override
  String get updatesErrorState =>
      'The updater’s security state could not be read or saved. Keep the app’s data and contact its distributor.';

  @override
  String get updatesErrorPackage =>
      'The package does not match the expected update or this app’s signature. It will not be installed.';

  @override
  String get updatesErrorInstall =>
      'Android could not complete the update. Keep the installed app and try again.';

  @override
  String get updatesErrorNetwork =>
      'The check or download could not complete. Check your connection and available storage, then try again.';

  @override
  String get updatesExplanationMac =>
      'Arveil can tell you when there is a new version and open its download. You install it yourself: quit Arveil and replace the app in Applications. Your profile and conversations stay; do not delete the app\'s data.';

  @override
  String get updatesPrivacyMac =>
      'Checks contact this distribution’s update service independently of your server. That service sees your IP address and the time, but receives neither your identity nor your installed version. Your browser downloads the new version from GitHub.';

  @override
  String get updatesOpenDownload => 'Download in the browser';

  @override
  String get updatesMacReplace =>
      'When it finishes, open the ZIP, quit Arveil and drag the new app into Applications, replacing the old one. If you installed it with Homebrew, use “brew upgrade --cask arveil” instead. The first time you open the new version, macOS asks you to allow it in System Settings → Privacy & Security.';

  @override
  String get updatesErrorFormat =>
      'The update service sent an announcement this app cannot read. Nothing was accepted.';

  @override
  String get updatesErrorChannel =>
      'The announcement is for a different update channel than this app’s. It was rejected.';

  @override
  String get updatesErrorStorage =>
      'Android could not prepare the installation. Free up some storage and try again; the download is kept.';

  @override
  String get updatesErrorBrowser => 'No app could open the release notes link.';

  @override
  String updatesNotesLink(String host) {
    return 'Release notes on $host';
  }

  @override
  String get profileClose => 'Close profile';

  @override
  String get profileStateUnreadable =>
      'The profile\'s state could not be read.';

  @override
  String get profileReadAgain => 'Read again';

  @override
  String get enrollBack => 'Back to setup';

  @override
  String get operationInProgress => 'Operation in progress';

  @override
  String get operationInProgressDetail =>
      'Operation in progress. Confirmed progress stays saved in the profile.';

  @override
  String get welcomeTitle => 'Your identity, on this device';

  @override
  String get welcomeBody =>
      'Open your profile, or prepare a new one to join with an invitation.';

  @override
  String get welcomeKeyNote =>
      'The profile is encrypted with a key kept in this device\'s secure storage. If that key is lost, the local history cannot be recovered.';

  @override
  String get profileOpen => 'Open profile';

  @override
  String get enrollTitleRetry => 'Resume your setup';

  @override
  String get enrollBodyRetry =>
      'Your progress is saved. Use the same invitation to continue with your identity.';

  @override
  String get enrollBody =>
      'Ask the administrator for your invitation link, or for the server details and an invitation. Paste the link or the whole message: the app finds each one. Your identity is created on this device when you continue.';

  @override
  String get setupRedeeming => 'Waiting to confirm the invitation.';

  @override
  String get setupRedeemed =>
      'Invitation accepted. The configuration has not arrived yet.';

  @override
  String get setupPublishing =>
      'Configuration received. The mailbox and messaging keys are not finished yet.';

  @override
  String get setupIdentityReady => 'Your local identity is already created.';

  @override
  String get setupNew => 'Ready to create your identity.';

  @override
  String get enrollRelayLabel => 'Invitation link or server details';

  @override
  String get enrollRelayInvalid =>
      'Paste the invitation link or the complete server details.';

  @override
  String get enrollInviteLabel => 'Invitation';

  @override
  String get enrollInviteHelper =>
      'It is not stored. Keep it until setup is complete.';

  @override
  String get enrollInviteInvalid =>
      'The invitation must contain 64 hexadecimal characters.';

  @override
  String get enrollRetry => 'Retry setup';

  @override
  String get enrollSubmit => 'Create identity and join';

  @override
  String get enrollPair => 'Link with my other device';

  @override
  String get enrollRestore => 'Restore from a kit';

  @override
  String get kitReminderNever =>
      'Without a kit or another linked device, losing this device means losing your identity.';

  @override
  String get kitReminderStale =>
      'Your devices changed after you saved the kit. Save a new one so that a recovery knows about them.';

  @override
  String get kitSave => 'Save kit';

  @override
  String get later => 'Later';

  @override
  String get recoveryRollbackWarning =>
      'The server knew a manifest older than your kit. Check the revocations with a contact or a surviving device before trusting its state.';

  @override
  String get manageDevices => 'Manage devices';

  @override
  String get encryptedHistory => 'Encrypted history';

  @override
  String get linkedDeviceKitNote =>
      'This device is linked. The identity kit is exported from the administration device.';

  @override
  String get errorSecureStorageUnavailable =>
      'The device\'s secure storage is not available. Unlock the device and check the permission to use secure storage.';

  @override
  String get errorProfileKeyMissing =>
      'This profile\'s key is missing, so its local history cannot be opened. Keep the profile until the key is recovered.';

  @override
  String get errorEnrollmentUnreadable =>
      'Setup finished, but the profile could not be read. Close it and open it again.';

  @override
  String get errorOperationUnreadable =>
      'The operation finished, but the profile could not be read. Close it and open it again.';

  @override
  String get pairingConfirmationStarted =>
      'Confirmation has already started. Resume finishing the link.';

  @override
  String get errorBadKey => 'The profile key is not in a valid format.';

  @override
  String get errorNoRandomness => 'The system could not generate a secure key.';

  @override
  String get errorProfileInUse =>
      'The profile is open in another session. Close it and try again.';

  @override
  String get errorProfileClosing => 'The profile is still closing. Try again.';

  @override
  String get errorProfileTooNew =>
      'A newer version of Arveil saved this profile. Update the app to open it; the profile has not been changed.';

  @override
  String get errorProfileUnusable =>
      'Arveil does not recognise the saved profile with this device\'s key. Do not delete the data: close the app and try again.';

  @override
  String get errorProfileIo =>
      'The profile could not be accessed. Check the device\'s storage space and permissions.';

  @override
  String get errorSecureStoragePrepare =>
      'The profile\'s secure storage could not be prepared. Try again.';

  @override
  String get errorTransport =>
      'Could not connect to the server. Check the connection and follow the pending operation\'s instructions.';

  @override
  String get errorDomain =>
      'Check the details and whether the operation is still valid. Keep the profile; do not start a different setup to retry.';

  @override
  String get errorProtocol =>
      'The server did not accept the operation. Check the details with its administrator; a recovery may need a more recent kit.';

  @override
  String get errorPairingQuota =>
      'The server is limiting pairing attempts from this network. Wait a few minutes (up to 10) before generating a new code; retrying sooner does not help.';

  @override
  String get errorPairingNoAnswer =>
      'The new device did not answer this code, or the code is no longer valid. Check that the new device still shows it; if not, generate another there and paste it here.';

  @override
  String get errorPairingExpired =>
      'The code expired without an answer from the administration device. Generate another and paste it there before it expires.';

  @override
  String get errorQuota =>
      'The server reached one of its limits and did not accept the operation. Wait a few minutes before trying again; if it keeps happening, tell whoever runs it.';

  @override
  String get errorBusy =>
      'Another operation is in progress. Wait and try again.';

  @override
  String get errorNoSpace =>
      'There is no space left on the device. Free some space and try again.';

  @override
  String get errorStorage =>
      'Progress could not be saved. Check storage and try again.';

  @override
  String get errorInterrupted =>
      'The operation was interrupted. You can try again.';

  @override
  String get errorUnknown =>
      'The operation could not be completed. Close the profile and open it again.';

  @override
  String get syncWhenNow => 'just now';

  @override
  String syncWhenMinutes(int minutes) {
    return '$minutes min ago';
  }

  @override
  String syncWhenTime(String time) {
    return 'at $time';
  }

  @override
  String syncLastSuffix(String when) {
    return ' · last synced $when';
  }

  @override
  String get syncNever => 'Not synced yet';

  @override
  String get syncSyncing => 'Syncing…';

  @override
  String syncSynced(String when) {
    return 'Synced $when';
  }

  @override
  String syncIncomplete(String last) {
    return 'Sync incomplete$last';
  }

  @override
  String syncOffline(String last) {
    return 'No connection to your server$last';
  }

  @override
  String syncRefused(String last) {
    return 'The server refused to sync$last';
  }

  @override
  String syncLocalFailure(String last) {
    return 'Could not save on this device$last';
  }

  @override
  String get chatErrorHistory =>
      'The local history could not be read. Keep the profile and open it again.';

  @override
  String get chatErrorConversation =>
      'This conversation could not be read. Try again.';

  @override
  String get chatErrorOlder =>
      'Earlier messages could not be read. You can retry.';

  @override
  String get chatSyncPending =>
      'Sync pending. You can read and write offline; use Sync to retry.';

  @override
  String get chatSyncRefused =>
      'The server did not accept the sync. Your messages stay saved on this device; check the server details with whoever runs it.';

  @override
  String get chatSyncIncomplete =>
      'The server did not accept part of the sync; it will be tried again. If it keeps happening, tell whoever runs it.';

  @override
  String chatDeviceFull(String name) {
    return 'A device of $name is not collecting messages. The ones for that device wait here and will be sent in order.';
  }

  @override
  String chatDevicesFull(String names) {
    return 'Some devices of $names are not collecting messages. The ones for those devices wait here and will be sent in order.';
  }

  @override
  String ownDeviceFullTitle(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count of your devices are not collecting messages',
      one: 'One of your devices is not collecting messages',
    );
    return '$_temp0';
  }

  @override
  String ownDeviceFull(int count, String ids) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other:
          'Devices $ids. Open Arveil on them to receive them or, if you no longer use them, revoke them in Devices.',
      one:
          'Device $ids. Open Arveil on it to receive them or, if you no longer use it, revoke it in Devices.',
    );
    return '$_temp0';
  }

  @override
  String ownDeviceFullLinked(int count, String ids) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other:
          'Devices $ids. Open Arveil on them to receive them or, if you no longer use them, revoke them from the administration profile.',
      one:
          'Device $ids. Open Arveil on it to receive them or, if you no longer use it, revoke it from the administration profile.',
    );
    return '$_temp0';
  }

  @override
  String get chatMessagesWaiting =>
      'Some messages cannot be read yet because something about this conversation has not arrived. They will appear by themselves when it does.';

  @override
  String get chatMessageTooLong => 'Write a message of up to 32 KiB.';

  @override
  String get chatSavedRetrySync =>
      'Message saved. Retry syncing; do not send it again.';

  @override
  String get chatSaveUnconfirmed =>
      'Saving was not confirmed. Keep the draft and check the history before retrying.';

  @override
  String get chatFileSaveUnconfirmed =>
      'Saving the file was not confirmed. Check the history before attaching it again.';

  @override
  String get chatTransferIncomplete =>
      'The operation did not complete. Check the file\'s state: resume its transfer, or sync if it is ready.';

  @override
  String get chatCancelFailed =>
      'Could not cancel. The transfer may have finished; check its state.';

  @override
  String get chatCreatedSyncPending =>
      'Conversation saved. Sync to finish sending the invitation; do not create it again.';

  @override
  String get chatCreateUnconfirmed =>
      'Creation was not confirmed. Check the routes, the connection and that your contacts have keys available. Check the list before retrying.';

  @override
  String get dialogSaveHistory => 'Save encrypted history';

  @override
  String get dialogOpenHistory => 'Open encrypted history';

  @override
  String get dialogSaveKit => 'Save encrypted identity kit';

  @override
  String get dialogOpenKit => 'Open identity kit';

  @override
  String get kitTooLarge => 'The kit exceeds the 4 MiB size limit.';

  @override
  String get dialogChooseFile => 'Choose file';

  @override
  String get dialogSaveFileCopy => 'Save a copy of the file';

  @override
  String get recoveryIncomplete =>
      'Choose the kit, enter its key and the server details, and confirm the consequences of the recovery.';

  @override
  String get kitTitle => 'Identity kit';

  @override
  String get kitExplanation =>
      'The kit recovers your identity, not the history or the state of groups. Keep the encrypted file and its key apart; together they allow taking control of the identity.';

  @override
  String get kitRevealSavedKey => 'Show the saved kit\'s key';

  @override
  String get kitSavedKeyNow =>
      'File saved. Now keep this key separately, for example in your password manager. Arveil does not keep it.';

  @override
  String get kitKeyDisappears =>
      'The key disappears when you leave this screen or switch apps. If you only switch apps, you can confirm that you saved it when you return. If you lose it, create a new kit.';

  @override
  String get kitKeyHidden => 'The key is no longer shown. Did you save it?';

  @override
  String get kitKeyHiddenYes => 'Yes, I saved it';

  @override
  String get kitKeyHiddenNo => 'No: create another kit';

  @override
  String get kitLatestPair => 'Only the latest file and its key work together.';

  @override
  String kitFileSaved(String name, String time) {
    return 'Saved at $time. Proposed name: $name; if it already existed, the system may have added a number.';
  }

  @override
  String get secretCopy => 'Copy key';

  @override
  String get secretCopied => 'Key copied';

  @override
  String get kitKeySavedConfirm => 'I have saved the key separately';

  @override
  String get kitSavedByConfirmation =>
      'Kit and key saved, as you confirmed. Export a new one after changing your devices.';

  @override
  String get kitDeferredWarning =>
      'Kit postponed: losing the administration device without a kit may prevent recovering your identity.';

  @override
  String get kitSaveEncrypted => 'Save encrypted kit';

  @override
  String get kitPostpone => 'Postpone the kit';

  @override
  String get recoveryTitle => 'Recover my identity';

  @override
  String get recoveryExplanation =>
      'Use the most recent kit and its key. This recovery creates a new administration device and revokes the earlier devices listed in the manifest. The history is not recovered; you will have to join groups again.';

  @override
  String get recoveryRelayLabel => 'Original server details';

  @override
  String get recoveryChooseKit => 'Choose encrypted kit';

  @override
  String get recoveryKitChosen => 'Kit chosen: change file';

  @override
  String get recoveryKitKey => 'Kit key';

  @override
  String get recoveryConsent =>
      'I understand that the earlier devices will be revoked and their history will not be recovered.';

  @override
  String get recoveryRestore => 'Restore identity and revoke devices';

  @override
  String get recoveryResumeTitle => 'Continue the recovery';

  @override
  String get recoveryResumeBody =>
      'The identity and the new device\'s keys are saved. The server may already have accepted revoking the earlier ones. Resume this same operation; you do not need to open the kit again or create another profile.';

  @override
  String get recoveryResume => 'Resume recovery';

  @override
  String get keyPackagesTitle => 'Keys for new groups';

  @override
  String get keyPackagesExplanation =>
      'This device publishes single-use keys so that other people can start conversations with it. Existing conversations keep their own keys.';

  @override
  String get keyPackagesUnknown => 'Availability not checked';

  @override
  String get keyPackagesEmpty => 'Last check: no keys available';

  @override
  String get keyPackagesLow => 'Last check: few keys left';

  @override
  String get keyPackagesReady => 'Last check: keys available';

  @override
  String keyPackagesCount(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count keys available according to the server.',
      one: '1 key available according to the server.',
    );
    return '$_temp0';
  }

  @override
  String keyPackagesCheckedAt(String date, String time) {
    return 'Checked on $date at $time. It may change when someone uses a key.';
  }

  @override
  String get keyPackagesNoneWarning =>
      'Other devices cannot start new conversations with this device until keys are available.';

  @override
  String get keyPackagesReplenishSoon =>
      'Replenish the keys before they run out.';

  @override
  String get keyPackagesPending =>
      'A publication is waiting for confirmation. Resuming sends the same saved batch; it does not regenerate those keys.';

  @override
  String get keyPackagesUnavailable =>
      'Could not update the availability. The last saved figure does not confirm the current state.';

  @override
  String get keyPackagesCheck => 'Check availability';

  @override
  String get keyPackagesResume => 'Resume publishing keys';

  @override
  String get keyPackagesReplenish => 'Replenish keys';

  @override
  String get attachmentSavedPending => 'Saved on this device · waiting to send';

  @override
  String get attachmentDownloadInterrupted => 'Download interrupted';

  @override
  String get attachmentDownloadAwaiting => 'Download waiting for your approval';

  @override
  String get attachmentTransferring => 'Transferring…';

  @override
  String get attachmentTransferInterrupted =>
      'Transfer interrupted · you can resume';

  @override
  String get attachmentDownloaded =>
      'Downloaded and verified · encrypted private copy';

  @override
  String get deliveryNoRecipients => 'Saved locally · no recipients available';

  @override
  String get deliveryAccepted =>
      'Accepted by the server · not confirmed as read';

  @override
  String get deliveryRejected => 'A mailbox rejected the message';

  @override
  String get deliveryExpired => 'Delivery expired or unknown';

  @override
  String get attachmentReady => 'File ready · sending when you sync';

  @override
  String get attachmentCancelled =>
      'Transfer cancelled · incomplete copy removed';

  @override
  String get attachmentUnavailable =>
      'File unavailable or access refused. You can retry or ask for another copy.';

  @override
  String get attachmentExpiredOnRelay =>
      'The file expired on the server. Ask for it to be sent again.';

  @override
  String get attachmentUnverified =>
      'The file could not be verified. It cannot be saved outside Arveil.';

  @override
  String get attachmentLegacy =>
      'Attachment from an earlier version; it is not available on this screen.';

  @override
  String get attachmentSendResume => 'Send / resume';

  @override
  String get attachmentResumeDownload => 'Resume download';

  @override
  String get attachmentDownload => 'Download and open';

  @override
  String get attachmentCancel => 'Cancel transfer';

  @override
  String get attachmentSaveCopy => 'Save a copy…';

  @override
  String get devicesOperationFailed =>
      'The operation could not be completed. Check the saved state and sync again.';

  @override
  String get devicesReadFailed =>
      'Could not read the state of the devices. Try again.';

  @override
  String get devicesRevokeTitle => 'Revoke this device?';

  @override
  String get devicesRevokeCheckId =>
      'Check the full identifier on the other device before continuing.';

  @override
  String get devicesRevokeConsequences =>
      'Revoking is permanent. It is saved here and published when you connect. The server blocks the device once it accepts the change; conversations also need to remove it from their group. It does not erase the copies or history the device already has.';

  @override
  String get cancel => 'Cancel';

  @override
  String get devicesRevokeConfirm => 'Revoke permanently';

  @override
  String get devicesTitle => 'Devices';

  @override
  String get devicesKnownState =>
      'State known to this profile. Being authorized does not mean a device is connected.';

  @override
  String get devicesSync => 'Sync devices';

  @override
  String get devicesReadLocal => 'Read the local state again';

  @override
  String get devicesAdministrator => 'This profile can manage its devices.';

  @override
  String get devicesLinked =>
      'This device is linked. Revoke devices from the administration profile.';

  @override
  String devicesManifestVersion(String sequence) {
    return 'Local manifest version: $sequence';
  }

  @override
  String devicesPartialInventory(int active, int revoked) {
    return 'Partial inventory: the manifest includes $active authorized and $revoked revoked credentials whose device identifiers this profile does not know. Use the administration device to manage them.';
  }

  @override
  String get devicesThis => 'This device';

  @override
  String get devicesLinkedDevice => 'Linked device';

  @override
  String get devicesRevokedLocally => 'Revoked according to the local state';

  @override
  String get devicesNotRevoked => 'Not recorded as revoked in this profile';

  @override
  String get devicesRevocationAccepted => 'Revocation accepted by the server';

  @override
  String get devicesRevocationPending =>
      'Revocation waiting to be published to the server';

  @override
  String devicesGroupsWaiting(int count) {
    return 'Local conversations still to remove it: $count';
  }

  @override
  String get devicesGroupsWaitingHelp =>
      'Sync to receive the changes, and to remove it where this device coordinates those of the group. Elsewhere, that is up to the device that does; meanwhile, sending stays blocked for those who know about the revocation.';

  @override
  String devicesNoticesPending(int count) {
    return 'Notices waiting to be published: $count';
  }

  @override
  String devicesNoticesUnconfirmed(int count) {
    return 'Notices refused or expired without confirmation: $count. Check with the other participants.';
  }

  @override
  String devicesNoticesWithoutRoute(int count) {
    return 'Notices that could not be prepared for lack of a route: $count. The routes need checking; they are not resent automatically.';
  }

  @override
  String get devicesAcceptanceCaveat =>
      'The server accepting it does not confirm that the other devices received the notice.';

  @override
  String get devicesRevoke => 'Revoke device';

  @override
  String get pairingTitle => 'Link this device';

  @override
  String get pairingExplanation =>
      'Use your administration device to authorize this profile. Linking keeps your identity; it does not copy the earlier history.';

  @override
  String get pairingRelayLabel => 'Server details';

  @override
  String get pairingRelayInvalid => 'Paste the complete server details.';

  @override
  String get pairingGenerate => 'Generate a link code';

  @override
  String get pairingConfirmationSaved =>
      'The confirmation is saved. The setup on the server still has to finish.';

  @override
  String get pairingResumeFinish => 'Resume finishing';

  @override
  String get pairingExpired =>
      'This session has expired. Cancel it and generate a new code.';

  @override
  String get pairingComparisonCode => 'Comparison code';

  @override
  String get pairingCompareHelp =>
      'Check both screens. Enter here the code the administration device shows. If they differ, cancel.';

  @override
  String get pairingOtherCode => 'The other device\'s code';

  @override
  String get pairingConfirmComparison => 'Confirm comparison';

  @override
  String get pairingShareCode =>
      'Copy this code and paste it on the administration device, in “Link another device”, through a private channel.';

  @override
  String get pairingCopyCode => 'Copy code';

  @override
  String get pairingCodeCopied =>
      'Code copied. You can leave Arveil to send it: when you come back, this screen keeps waiting.';

  @override
  String pairingExpiresIn(String time) {
    return 'Expires in $time.';
  }

  @override
  String pairingExpiresInSpoken(int minutes) {
    String _temp0 = intl.Intl.pluralLogic(
      minutes,
      locale: localeName,
      other: 'Expires in $minutes minutes or less.',
      one: 'Expires in a minute or less.',
    );
    return '$_temp0';
  }

  @override
  String get pairingWaiting => 'Waiting for the administration device…';

  @override
  String get pairingWaitInterrupted =>
      'The wait stopped, but the code is still valid until it expires. Keep waiting, or cancel and generate another one.';

  @override
  String get pairingResumeWait => 'Keep waiting';

  @override
  String get pairingCancel => 'Cancel linking';

  @override
  String get pairingCancelNote =>
      'Cancelling stops this local enrollment. If the administration device already issued an authorization, it is not revoked.';

  @override
  String get pairingOtherTitle => 'Link another device';

  @override
  String get pairingServerDetailsStep =>
      'On the new device, choose “Link with my other device”. It first asks for this server\'s details: copy them here and send them to it.';

  @override
  String get pairingCopyServerDetails => 'Copy server details';

  @override
  String get pairingServerDetailsCopied => 'Server details copied.';

  @override
  String get pairingPasteOwnCode =>
      'Paste only the code of a device of yours that is in front of you. You will compare the number before authorizing it.';

  @override
  String get pairingCodeLabel => 'Link code';

  @override
  String get pairingCodeInvalid => 'Paste the complete link code.';

  @override
  String get pairingAuthorize => 'Compare the number';

  @override
  String get pairingKeepOpen =>
      'Then go back to Arveil on the new device: this screen waits up to 90 seconds for it to answer.';

  @override
  String get archiveFailed =>
      'The operation could not be completed. Check the file, its key and that it belongs to your identity. At most 10,000 records; exports of up to 48 MiB of content and imports of files up to 64 MiB.';

  @override
  String archiveSaved(int records, int files, int missing) {
    return 'File saved: $records records, $files attachments with a copy, $missing without.';
  }

  @override
  String archiveImported(int imported, int duplicates) {
    return '$imported records imported; $duplicates already present, kept unchanged.';
  }

  @override
  String get archiveFileSaved => 'Attachment copy saved to the chosen place.';

  @override
  String get archiveTitle => 'Encrypted history';

  @override
  String get archiveExplanation =>
      'The encrypted history recovers the available messages and attachments, without recovering the identity or group sessions. Restore your identity with its kit first if you lost the device.';

  @override
  String get archiveKeepApart =>
      'Keep the file and its key apart. Together they allow reading this copy of the past. Pending attachments are not downloaded; older CLI files may appear without a copy.';

  @override
  String get archiveConsent =>
      'I understand that this copy allows reading the history';

  @override
  String get archiveSave => 'Save encrypted history';

  @override
  String get archiveRevealKey => 'Show the saved file\'s key';

  @override
  String get archiveKeyNote =>
      'Keep this key separately. It disappears when you leave or switch apps; Arveil does not keep it.';

  @override
  String get archiveKeySaved => 'I have saved the key';

  @override
  String get archiveImportTitle => 'Import history';

  @override
  String get archiveImportNote =>
      'Only a file from this identity is accepted. The records are added as read-only history: they are not resent and give no access to groups. An imported file does not prove who wrote its messages.';

  @override
  String get archiveChooseFile => 'Choose encrypted file';

  @override
  String get archiveFileChosen => 'File chosen; change';

  @override
  String get archiveKeyLabel => 'File key';

  @override
  String get archiveImport => 'Import as history';

  @override
  String get archiveImportedTitle => 'Imported history · read-only';

  @override
  String get archiveEmpty => 'No records imported yet.';

  @override
  String archiveEntryOutgoing(String group) {
    return 'Group $group · Outgoing';
  }

  @override
  String archiveEntryIncoming(String group) {
    return 'Group $group · Incoming';
  }

  @override
  String archiveEntrySender(String header, String sender) {
    return '$header · $sender, according to the file';
  }

  @override
  String get archiveNoFileCopy => 'No copy of the attachment in this file';

  @override
  String get archiveSaveFileCopy => 'Save a copy of the attachment';

  @override
  String get archiveOlder => 'See earlier records';

  @override
  String get archiveBackToStart => 'Back to the start of the history';

  @override
  String get contactsReadFailed => 'Could not read the contacts. Try again.';

  @override
  String get contactsChoose => 'Choose contacts';

  @override
  String get contactsTitle => 'Contacts';

  @override
  String get contactAdd => 'Add contact';

  @override
  String get retry => 'Retry';

  @override
  String get contactsNamesLocal =>
      'Names are local and do not verify anyone. You can talk now and compare the safety number through another channel later.';

  @override
  String get contactsDeviceLimit =>
      'Saved devices not recorded as revoked will be included. Maximum: 16 devices.';

  @override
  String get contactsEmpty => 'You have no saved contacts yet.';

  @override
  String get verified => 'Verified';

  @override
  String get unverified => 'Unverified';

  @override
  String get contactNeedsRoute => 'Add a route to start talking';

  @override
  String contactDevicesAvailable(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count devices available',
      one: '1 device available',
    );
    return '$_temp0';
  }

  @override
  String get contactsTooMany => 'Select at most 16 devices.';

  @override
  String contactsUse(int count) {
    return 'Use contacts ($count)';
  }

  @override
  String get contactRouteInvalid =>
      'Check the contact\'s complete route. It must come from another device.';

  @override
  String get contactSaved => 'Contact saved in this profile.';

  @override
  String get contactSaveFailed =>
      'Could not save. Check the name and the comparison; keep the profile and try again.';

  @override
  String get contactVerifiedNotice => 'Identity verified.';

  @override
  String get contactVerifyFailed =>
      'The comparison could not be confirmed. Reopen the contact and compare the number again.';

  @override
  String get contactDetails => 'Contact details';

  @override
  String get contactNameLabel => 'Local name (optional)';

  @override
  String get contactNameHelper =>
      'Only saved in this profile. It does not verify the identity.';

  @override
  String get contactRouteLabel => 'Contact route';

  @override
  String get contactRouteHelper =>
      'Ask the person you want to add for their route on this server.';

  @override
  String get contactPrepare => 'Prepare contact';

  @override
  String contactIdentity(String identity) {
    return 'Identity $identity';
  }

  @override
  String get contactCompareHelp =>
      'Compare this number with the other person through another channel. The local name does not replace this check.';

  @override
  String contactRoutes(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count saved routes',
      one: '1 saved route',
    );
    return '$_temp0';
  }

  @override
  String contactDevice(String id) {
    return 'Device $id';
  }

  @override
  String contactDeviceRevoked(String id) {
    return 'Device $id · Revoked';
  }

  @override
  String get contactUpdateRoute =>
      'To add or update a route, go back to Add contact. Check that the identity matches and keep the name you want to use.';

  @override
  String get contactSave => 'Save contact';

  @override
  String get contactSaveName => 'Save name';

  @override
  String peerUnnamed(String id) {
    return 'Unnamed · $id';
  }

  @override
  String get nameThisPerson => 'Name this person';

  @override
  String get renamePerson => 'Rename';

  @override
  String get nameDialogTitle => 'This person\'s name';

  @override
  String get nameDialogLabel => 'Name';

  @override
  String get nameDialogHelper =>
      'Only you see it, in this profile. It is not sent to anyone and does not verify the identity; compare the safety number for that.';

  @override
  String get nameSaved => 'Name saved in this profile.';

  @override
  String get nameSaveFailed =>
      'Could not save the name. Check it (at most 128 characters, on one line) and try again.';

  @override
  String get nameBannerOne =>
      'You have not named this person yet. Only you will see the name.';

  @override
  String nameBannerMany(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count people in this conversation have no name.',
      one: 'One person in this conversation has no name.',
    );
    return '$_temp0 Only you will see the names.';
  }

  @override
  String get nameThem => 'Name them';

  @override
  String get newConversationNamed =>
      'The conversation was created, but a name could not be saved. Add it from the conversation details.';

  @override
  String clockTime12(String time, String period) {
    return '$time $period';
  }

  @override
  String get clockAm => 'AM';

  @override
  String get clockPm => 'PM';

  @override
  String get shortDateMonths =>
      'Jan Feb Mar Apr May Jun Jul Aug Sep Oct Nov Dec';

  @override
  String shortDate(String day, String month, String year) {
    return '$month $day, $year';
  }

  @override
  String noticeAdded(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'added $count devices',
      one: 'added a device',
    );
    return '$_temp0';
  }

  @override
  String noticeRemoved(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'removed $count devices',
      one: 'removed a device',
    );
    return '$_temp0';
  }

  @override
  String noticeBoth(String first, String second) {
    return '$first and $second';
  }

  @override
  String noticeSentence(String who, String change) {
    return '$who $change.';
  }

  @override
  String get noticeSomeone => 'A contact';

  @override
  String noticeLost(String who) {
    return 'Messages from $who in this conversation were lost. If new ones do not arrive, start another conversation with them.';
  }

  @override
  String get noticeLostGroup =>
      'Messages in this conversation were lost. If new ones do not arrive, start another one or ask for one to be started.';

  @override
  String previewAttachment(String name) {
    return 'Attachment: $name';
  }

  @override
  String previewOwn(String text) {
    return 'You: $text';
  }

  @override
  String get conversationEvent => 'Conversation event';

  @override
  String conversationFallback(String id) {
    return 'Conversation $id';
  }

  @override
  String get sendFile => 'Send file';

  @override
  String attachConfirm(String name, String size, String conversation) {
    return '$name\n$size\n\nConversation: $conversation\n\nAn encrypted private copy is kept to complete or resume sending.';
  }

  @override
  String get fileReadFailed =>
      'Could not read the file. Choose an accessible one smaller than 25 MiB.';

  @override
  String get exportTitle => 'Save a copy outside Arveil';

  @override
  String get exportWarning =>
      'The copy will be outside Arveil\'s encrypted profile and may end up in the destination\'s backups. Choose where to save it.';

  @override
  String get exportChoose => 'Choose destination';

  @override
  String get exportSaved => 'Copy saved to the chosen place.';

  @override
  String get exportFailed =>
      'Could not save the copy. The private file is kept; try again.';

  @override
  String get participants => 'Participants';

  @override
  String get participantsYou => 'Your identity';

  @override
  String identityDevice(String identity, String device) {
    return 'Identity $identity · device $device';
  }

  @override
  String get revoked => 'Revoked';

  @override
  String get close => 'Close';

  @override
  String get ownRouteTitle => 'Your contact route';

  @override
  String get ownRouteShare =>
      'Share it only with the people you want to be able to write to this device. You can start talking straight away and compare the safety number through another channel later, from the conversation details.';

  @override
  String get ownRouteCopy => 'Copy route';

  @override
  String get ownRouteFailed => 'Could not get this device\'s route.';

  @override
  String get backToConversations => 'Back to conversations';

  @override
  String get newConversation => 'New conversation';

  @override
  String get sync => 'Sync';

  @override
  String get syncing => 'Syncing';

  @override
  String get chooseConversation => 'Choose a conversation to read it.';

  @override
  String get conversationsEmpty => 'No saved conversations yet.';

  @override
  String get conversationsEmptyHelp =>
      'Create one with a contact route, or sync to receive an invitation.';

  @override
  String conversationCounts(int devices, int messages) {
    String _temp0 = intl.Intl.pluralLogic(
      devices,
      locale: localeName,
      other: '$devices devices',
      one: '1 device',
    );
    String _temp1 = intl.Intl.pluralLogic(
      messages,
      locale: localeName,
      other: '$messages messages',
      one: '1 message',
    );
    return '$_temp0 · $_temp1';
  }

  @override
  String unreadMessages(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count unread messages',
      one: '1 unread message',
    );
    return '$_temp0';
  }

  @override
  String get savingMessage => 'Saving message';

  @override
  String get firstMessage => 'Write the first message.';

  @override
  String get reading => 'Reading…';

  @override
  String get loadOlder => 'Load earlier';

  @override
  String get attachFile => 'Attach file';

  @override
  String get messageHint => 'Message';

  @override
  String get send => 'Send';

  @override
  String get noticeSigned => 'The change is signed by their verified identity.';

  @override
  String get noticeCompare =>
      'Compare their safety number if you did not expect this change.';

  @override
  String get legacyAttachment => 'Attachment (available from the CLI)';

  @override
  String get sentFromOtherDevice => 'Sent from another of your devices';

  @override
  String get receivedHere => 'Received on this device';

  @override
  String get newConversationRoutesInvalid =>
      'Check the complete routes: between one and sixteen different devices, not including this one.';

  @override
  String get newConversationChooseContacts => 'Choose saved contacts';

  @override
  String get newConversationRoutesHelp =>
      'Or use a new route. Ask your contacts for their route on this server and paste one route per line. Comparing the safety number with each person is optional now: you can do it later from the conversation details.';

  @override
  String get newConversationRoutesLabel => 'Contact routes';

  @override
  String get newConversationPrepare => 'Prepare comparison';

  @override
  String get newConversationLater =>
      'They will appear as unverified. You can compare the number later from the conversation details, or scan their code in person.';

  @override
  String get newConversationCreate => 'Create conversation';

  @override
  String get deliveryNone =>
      'Saved only on this device: no recipients available';

  @override
  String get deliveryWaiting => 'Waiting to send';

  @override
  String get deliveryAcceptedShort => 'Accepted by the server';

  @override
  String safetyNumberLabel(String groups) {
    return 'Safety number: $groups';
  }

  @override
  String get today => 'Today';

  @override
  String get yesterday => 'Yesterday';

  @override
  String get chatSearchHint => 'Search chats';

  @override
  String get chatSearchClear => 'Clear the search';

  @override
  String chatSearchNone(String query) {
    return 'No chat matches “$query”';
  }

  @override
  String get kitReminderTitle => 'Save your identity kit';

  @override
  String get kitReminderStaleTitle => 'Update your identity kit';

  @override
  String get recoveryWarningTitle => 'Check the revocations';

  @override
  String get offlineTitle => 'Offline';

  @override
  String get syncIncompleteTitle => 'Sync incomplete';

  @override
  String get syncRefusedTitle => 'Sync refused';

  @override
  String get syncLocalFailureTitle => 'Could not save';

  @override
  String get conversationDetails => 'Conversation details';

  @override
  String conversationPeople(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count people',
      one: '1 person',
    );
    return '$_temp0';
  }

  @override
  String get detailsFiles => 'Files';

  @override
  String get detailsNoFiles => 'No files in the loaded history.';

  @override
  String get messageDetails => 'Message details';

  @override
  String messageRecordedAt(String when) {
    return 'Recorded on this device: $when';
  }

  @override
  String get deliveryPerMailbox => 'Delivery per mailbox';

  @override
  String mailboxNumber(int number) {
    return 'Mailbox $number';
  }

  @override
  String get mailboxRejected => 'The mailbox refused the message';

  @override
  String get mailboxRevoked => 'Its device was revoked and will not receive it';

  @override
  String get mailboxOwnWaiting => 'Waiting to send to another device of yours';

  @override
  String get copyText => 'Copy text';

  @override
  String get textCopied => 'Text copied';

  @override
  String devicesCount(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count devices',
      one: '1 device',
    );
    return '$_temp0';
  }

  @override
  String get settingsSecurity => 'Security and recovery';

  @override
  String get settingsConnection => 'Connection';

  @override
  String get settingsApp => 'App';

  @override
  String get kitStateNever => 'Not saved';

  @override
  String get kitStateStale => 'Out of date: your devices changed';

  @override
  String kitStateSaved(String date) {
    return 'Saved on $date';
  }

  @override
  String get identityAdministrator => 'This device manages your devices';

  @override
  String get identityLinked => 'Linked device';

  @override
  String get shareMyRouteHelp => 'So other people can add you';

  @override
  String get licenses => 'Open-source licences';

  @override
  String get licensesHelp =>
      'The notices of the libraries and typefaces Arveil uses';

  @override
  String get aboutTitle => 'About Arveil';

  @override
  String get aboutBody =>
      'End-to-end encrypted messaging: your messages go through the server of whoever invited you, which cannot read them. No accounts, no advertising and no analytics.';

  @override
  String aboutVersion(String version) {
    return 'Version $version';
  }

  @override
  String get aboutLocalBuild => 'Local build';

  @override
  String get aboutMadeBy => 'Made by KaiCorp Labs';

  @override
  String get aboutWebsite => 'Arveil website';

  @override
  String get privacyPolicy => 'Privacy policy';

  @override
  String get privacyPolicyHelp => 'What is kept, where, and how to delete it';

  @override
  String get aboutSource => 'Source code';

  @override
  String get aboutSourceHelp => 'Open source under the Apache License 2.0';

  @override
  String get aboutLegalese => '© 2026 KaiCorp Labs · Apache License 2.0';

  @override
  String get linkCopied => 'Could not open the browser: the link was copied';

  @override
  String get safetyNumberTitle => 'Safety number';

  @override
  String get numbersMatch => 'They match';

  @override
  String get numbersDiffer => 'They differ';

  @override
  String get mismatchTitle => 'The numbers do not match';

  @override
  String get mismatchBody =>
      'Do not verify this contact. The route may not be theirs or may have changed: ask them to send it again through another channel.';

  @override
  String get comparedWillVerify =>
      'They match: the contact will be saved as verified.';

  @override
  String get verifyAction => 'Verify';

  @override
  String peopleUnverified(int count) {
    return '$count unverified';
  }

  @override
  String get detailsMismatchBody =>
      'Do not verify this person. Another identity may be posing as them: ask them through another channel before sharing anything sensitive.';

  @override
  String get detailsVerifyFailed =>
      'Could not save the verification. Try again.';

  @override
  String get startTitle => 'How do you want to start?';

  @override
  String get startBody =>
      'Your identity is created on this device and only you keep it.';

  @override
  String get entryInvitation => 'Join with an invitation';

  @override
  String get entryInvitationHelp =>
      'With the server details and the invitation you were given.';

  @override
  String get entryPairingHelp =>
      'Your administration device authorizes this one.';

  @override
  String get entryRestoreHelp =>
      'Recover your identity with the kit and its key.';

  @override
  String enrollStep(int step, int total) {
    return 'Step $step of $total';
  }

  @override
  String get enrollServerTitle => 'Server details';

  @override
  String get enrollNext => 'Next';

  @override
  String get enrollPrevious => 'Back';

  @override
  String get enrollInviteTitle => 'Your invitation';

  @override
  String get enrollInviteBody =>
      'Paste the 64-character invitation the administrator gave you.';

  @override
  String get enrollInviteFound =>
      'The invitation came in the same message and is already filled in.';

  @override
  String get kitOfferTitle => 'Save your identity kit now';

  @override
  String get kitOfferRiskTitle => 'If you leave it for later';

  @override
  String get appearanceTitle => 'Appearance';

  @override
  String get appearanceSummary =>
      'Theme, colour, background, text size and language';

  @override
  String get themeTitle => 'Theme';

  @override
  String get themeSystem => 'System';

  @override
  String get themeLight => 'Light';

  @override
  String get themeDark => 'Dark';

  @override
  String get accentTitle => 'Accent colour';

  @override
  String get accentPine => 'Pine';

  @override
  String get accentLake => 'Lake';

  @override
  String get accentPlum => 'Plum';

  @override
  String get accentClay => 'Clay';

  @override
  String get accentMoss => 'Moss';

  @override
  String get accentSlate => 'Slate';

  @override
  String get wallpaperTitle => 'Conversation background';

  @override
  String get wallpaperPlain => 'Plain';

  @override
  String get wallpaperArcs => 'Arcs';

  @override
  String get wallpaperDots => 'Dots';

  @override
  String get wallpaperWaves => 'Waves';

  @override
  String get wallpaperDiamonds => 'Diamonds';

  @override
  String get textSizeTitle => 'Text size';

  @override
  String textSizeValue(int percent) {
    return '$percent%';
  }

  @override
  String get textSizeHelp => 'Applied on top of the system text size.';

  @override
  String get languageTitle => 'Language';

  @override
  String get languageSystem => 'System language';

  @override
  String get sampleReceived => 'Shall we meet on Saturday?';

  @override
  String get sampleOwn => 'Perfect! I will bring dessert.';

  @override
  String get you => 'You';

  @override
  String bubbleSaid(String who, String text) {
    return '$who: $text';
  }

  @override
  String bubbleSaidAt(String who, String time, String text) {
    return '$who, $time: $text';
  }

  @override
  String get diagnosticsTitle => 'Diagnostics';

  @override
  String get diagnosticsSummary => 'A report without secrets to ask for help';

  @override
  String get diagnosticsExplanation =>
      'If something fails, this report helps to understand why. Review it before sharing it: it is exactly what will be saved.';

  @override
  String get diagnosticsPrivacyTitle => 'Nothing that identifies you';

  @override
  String get diagnosticsPrivacyBody =>
      'It includes no keys, identifiers, routes, addresses, invitations, names or the content of your conversations.';

  @override
  String diagnosticsDiscarded(int count) {
    return 'Messages discarded since the app was opened: $count';
  }

  @override
  String diagnosticsWaiting(int count) {
    return 'Waiting: $count';
  }

  @override
  String get diagnosticsSave => 'Save report';

  @override
  String get diagnosticsSaveDialog => 'Save diagnostic report';

  @override
  String get diagnosticsSaved => 'Report saved';

  @override
  String get diagnosticsSaveFailed => 'The report could not be saved';

  @override
  String get languageSpanish => 'Español';

  @override
  String get languageEnglish => 'English';

  @override
  String get searchConversation => 'Search in the conversation';

  @override
  String get searchConversationHint => 'Search this conversation';

  @override
  String get searchConversationPrompt =>
      'Type to search this conversation’s messages.';

  @override
  String searchNoResults(String query) {
    return 'No message contains “$query”';
  }

  @override
  String get searchNothingRecent => 'Nothing among the most recent messages.';

  @override
  String get searchOlder => 'Search further back';

  @override
  String get searchFailed => 'The search failed. Try again.';

  @override
  String get closeSearch => 'Close the search';

  @override
  String get cardNotInvitation =>
      'This code is not an invitation: it is for linking a device or adding a contact.';

  @override
  String get cardNewerVersion =>
      'This link comes from a newer version of Arveil. Update the app and open it again.';

  @override
  String get cardAmbiguous =>
      'The message holds two different codes. Paste only one.';

  @override
  String get cardDamaged =>
      'The link is incomplete or damaged. Ask for it to be sent again.';

  @override
  String get enrollRelayHint => 'https://arveil.kaicorplabs.com/join#…';

  @override
  String get pairingLinkExplanation =>
      'On the device that holds your identity, open Settings › Link another device. It shows a code: scan it or paste its link here. Linking keeps your identity; it does not copy earlier history.';

  @override
  String get pairingScan => 'Scan the code';

  @override
  String get pairingLinkLabel => 'Link from the other device';

  @override
  String get pairingUseLink => 'Use this link';

  @override
  String get pairingLinkInvalid => 'Paste the link your other device shows.';

  @override
  String get pairingOlderDevice => 'My other device has an older version';

  @override
  String get pairingNewerFlow => 'Back to scanning or pasting a link';

  @override
  String get pairingJoining => 'Waiting for your other device…';

  @override
  String get pairingJoinCompare => 'Both devices show this number:';

  @override
  String get pairingJoinConfirmThere =>
      'If it matches your other device, confirm there. This device finishes on its own.';

  @override
  String get pairingLinkInterrupted =>
      'Linking was interrupted. Cancel it and scan the code again.';

  @override
  String get pairingOfferExplanation =>
      'Show a code on this screen. On the new device, choose “Link with my other device” and scan it, or open it as a link. Nothing is authorized until you confirm here.';

  @override
  String get pairingShowCode => 'Show code';

  @override
  String get pairingOfferHelp =>
      'Scan this code with the new device. If it has no camera, send it the link over a private channel.';

  @override
  String get pairingQrLabel => 'QR code to link a device';

  @override
  String get pairingCopyLink => 'Copy link';

  @override
  String get pairingLinkCopied =>
      'Link copied. Whoever opens it can ask to be linked, but only you authorize it here.';

  @override
  String get pairingOfferWaiting => 'Waiting for the new device…';

  @override
  String get pairingOfferInterrupted =>
      'The wait stopped, but the code stays valid until it expires.';

  @override
  String get pairingOfferClose => 'Close the code';

  @override
  String pairingAdminAsk(String name) {
    return 'Link “$name”?';
  }

  @override
  String get pairingAdminAskUnnamed => 'Link this device?';

  @override
  String get pairingAdminCompareNumber =>
      'Check that the new device shows the same number:';

  @override
  String get pairingApprove => 'Link';

  @override
  String get pairingDecline => 'Decline';

  @override
  String get pairingApproveNote =>
      'Linking signs an authorization for that device with your identity. If you do not recognise it or the number differs, decline it.';

  @override
  String get pairingLinkedDone =>
      'Device linked. It finishes on its own in a few seconds.';

  @override
  String get pairingDeclinedDone => 'Declined. Nothing was signed.';

  @override
  String get pairingDone => 'Done';

  @override
  String get pairingOlderDeviceAdmin =>
      'The new device shows a code (older version)';

  @override
  String get scanTitle => 'Scan code';

  @override
  String get scanHint =>
      'Fit the whole code inside the frame. Move closer slowly and hold the phone steady until it is read.';

  @override
  String get scanSearching => 'Looking for the code…';

  @override
  String get scanReadFailed =>
      'Could not read the camera image. Open the scanner again or paste the link.';

  @override
  String get pairingNewCode => 'Show a new code';

  @override
  String get scanDenied =>
      'Arveil may not use the camera. Paste the link instead, or allow it in the system settings.';

  @override
  String get scanUnavailable =>
      'No camera is available. Paste the link instead.';

  @override
  String get scanPasteInstead => 'Paste the link';

  @override
  String get scanNotLink => 'That code is not for linking a device.';

  @override
  String get errorLinkJoin =>
      'Linking did not finish: the code expired, it was declined on the other device, or another device answered first. Show a new code.';

  @override
  String get errorLinkExpired =>
      'The code expired or is no longer available. Show a new one.';

  @override
  String get cardMineTitle => 'My contact card';

  @override
  String get cardMineRow =>
      'Show your code or share a link so people can write to you';

  @override
  String get cardMineHelp =>
      'Whoever opens your card can write to you. If they scan your code in person, you are both verified.';

  @override
  String get cardShowCode => 'Show my code';

  @override
  String get cardShowCodeHelp =>
      'For someone in front of you. Valid for 10 minutes, once.';

  @override
  String get cardShareLink => 'Share my contact';

  @override
  String get cardShareLinkHelp =>
      'A link to send through another app. Valid for 30 days; you can revoke it.';

  @override
  String get cardNameLabel => 'Your name on your cards';

  @override
  String get cardNameHelper =>
      'Whoever opens your card sees it. It only describes you: each person decides what to call you.';

  @override
  String get cardNameSave => 'Save name';

  @override
  String get cardNameSaved => 'Name saved.';

  @override
  String get cardNameInvalid => 'That name cannot go on a card.';

  @override
  String get cardLinkCopied =>
      'Link copied. Paste it into a message for that person.';

  @override
  String get cardFailed => 'Your card could not be prepared.';

  @override
  String get cardSharedTitle => 'Shared links';

  @override
  String get cardSharedEmpty => 'No active links.';

  @override
  String cardSharedRow(String created, String expires) {
    return 'Made $created; expires $expires';
  }

  @override
  String get cardRevoke => 'Revoke';

  @override
  String get cardRevoked =>
      'Link revoked. Whoever uses it now arrives as a request without a link.';

  @override
  String get cardOlderRoute => 'Route for earlier versions';

  @override
  String get cardCodeTitle => 'My code';

  @override
  String get cardCodeHelp =>
      'Ask the other person to scan it with Arveil, in Contacts › Scan a code. You will both be verified.';

  @override
  String get cardCodeQrLabel => 'QR code of your contact';

  @override
  String get cardCodeExpired => 'The code expired. Go back and show it again.';

  @override
  String get cardOpenFailed => 'That link is not a contact on your server.';

  @override
  String get cardPreviewUnnamed => 'No name on the card';

  @override
  String cardPreviewSays(String name) {
    return 'Says they are $name';
  }

  @override
  String get cardPreviewScanned =>
      'You read their code in person: they will be verified.';

  @override
  String get cardPreviewLinked =>
      'It came as a link: they stay unverified until you compare the number.';

  @override
  String get cardStart => 'Start talking';

  @override
  String get cardStarted => 'Conversation created.';

  @override
  String get cardStartFailed => 'The conversation could not be started.';

  @override
  String get scanNotContact => 'That code is not a contact.';

  @override
  String get contactScan => 'Scan a code';

  @override
  String get contactOpenLink => 'Open a contact link';

  @override
  String get contactOpenLinkLabel => 'Contact link';

  @override
  String get contactOpenLinkInvalid =>
      'Paste the contact link you were sent. For a route from an earlier version, use Add contact.';

  @override
  String get contactOpen => 'Open';

  @override
  String get requestsTitle => 'Requests';

  @override
  String requestFromNamed(String name) {
    return '$name wants to talk to you';
  }

  @override
  String requestFromUnnamed(String id) {
    return 'Someone wants to talk to you ($id)';
  }

  @override
  String requestUsedLink(String date) {
    return 'Used your link from $date';
  }

  @override
  String get requestNoLink => 'Did not use any of your links';

  @override
  String get requestChecking => 'Scanned your code; checking…';

  @override
  String get requestInPerson => 'Scanned your code in person';

  @override
  String get requestAccept => 'Accept';

  @override
  String get requestDecline => 'Decline';

  @override
  String get requestFailed => 'The request could not be answered.';

  @override
  String get verifiedInPerson => 'Verified in person';

  @override
  String get linkJoinHasIdentity =>
      'This device already has an identity. The invitation is for a new person.';

  @override
  String get linkLinkHasIdentity =>
      'This device already has an identity. Open that code on the new device.';

  @override
  String get pushExplanation =>
      'Arveil can keep its own connection to your server and show a notice when new mail arrives, without Google or another app. The notice says only that there is activity; Arveil reads your messages when you open it.';

  @override
  String get pushEnable => 'Receive activity notices';

  @override
  String get pushReady => 'Connected. Your server will announce new activity.';

  @override
  String get pushConnecting => 'Connecting to your server…';

  @override
  String get pushPermission =>
      'Allow Arveil notifications in Android settings, then turn notices on again.';

  @override
  String get pushRefused =>
      'Your server no longer accepts this phone\'s notice key. Arveil renews it the next time it opens; if this stays, turn notices off and on.';

  @override
  String get pushNative =>
      'The notice service failed on this device. Arveil will try again; until then, open the app to receive messages.';

  @override
  String get pushUnavailable =>
      'Notices could not be updated. Check your connection to the server and Android permissions.';

  @override
  String get pushRemovalPending =>
      'Notices are off on this phone. The server could not be told yet; nothing is listening for it.';

  @override
  String get pushBattery =>
      'Android may pause Arveil to save battery, which delays or stops notices.';

  @override
  String get pushBatteryAction => 'Allow in background';

  @override
  String get pushPrivacy =>
      'While notices are on, your server and the network in between can see when this phone is connected and from which network.';

  @override
  String get pushLimits =>
      'Android shows a permanent “Waiting for activity” notification while notices are on; you can silence that channel. Force stop ends notices until you open Arveil again.';

  @override
  String get inviteTitle => 'Invite someone';

  @override
  String get inviteHelp =>
      'One invitation connects a person to your server and opens a chat with you. They can install Arveil from the same link and reopen it afterwards. Your device can be offline when they accept.';

  @override
  String get inviteCreate => 'Create personal invitation';

  @override
  String get inviteShareApp => 'Share the Arveil download only';

  @override
  String get inviteListTitle => 'Your invitations';

  @override
  String get inviteLocalList =>
      'Statuses reflect the last check. Refresh to check whether someone has accepted.';

  @override
  String get inviteEmpty => 'You have not created any invitations yet.';

  @override
  String get inviteShow => 'Show code or share';

  @override
  String get inviteShare => 'Share invitation';

  @override
  String get inviteShareMessage =>
      'Join me on Arveil to talk privately. Open this link; if you need to install the app, reopen the same link afterwards. This is a personal, single-use invitation.';

  @override
  String get invitePrivate =>
      'Send this link only to the person you want to invite. Whoever accepts it first can join your server and open a chat with you. It lasts seven days and can be revoked before use.';

  @override
  String get inviteWaiting => 'Waiting for acceptance';

  @override
  String get inviteUsed => 'Accepted · waiting for contact';

  @override
  String get inviteConnected => 'Contact connected';

  @override
  String get inviteExpired => 'Invitation expired';

  @override
  String get inviteRevoked => 'Invitation revoked';

  @override
  String get inviteRevoking => 'Revocation awaiting confirmation';

  @override
  String get inviteIssuing => 'Creation awaiting confirmation';

  @override
  String get inviteConnecting => 'Account connected · finishing the chat';

  @override
  String get inviteAccepting => 'Acceptance in progress';

  @override
  String get inviteOtherDevice =>
      'This invitation was created on another of your devices. You can revoke it here; to share it, open the device that created it.';

  @override
  String get inviteAcceptTitle => 'Accept invitation';

  @override
  String get inviteUnnamed => 'You have received an Arveil invitation';

  @override
  String get inviteConsent =>
      'Accepting uses this server and adds the inviter as a contact. If this is your first time, Arveil creates your own identity. It does not copy anyone else’s identity or messages.';

  @override
  String get inviteUnverified =>
      'The name was chosen by the person sharing the link. Scanning does not verify who they are: you can compare the contact’s safety number afterwards.';

  @override
  String get inviteNameHelp =>
      'Optional. This name is sent to the inviter when the chat opens.';

  @override
  String get inviteAccept => 'Accept and connect';

  @override
  String get inviteResume => 'Continue invitation';

  @override
  String get inviteResumeHelp =>
      'Progress is saved in this profile. You can continue without asking for another link.';

  @override
  String get inviteInputHelp =>
      'Ask a contact to open “Invite someone” in Arveil. Scan their code or paste the link they send.';

  @override
  String get inviteScan => 'Scan invitation';

  @override
  String get inviteLinkLabel => 'Invitation link';

  @override
  String get inviteOpen => 'Review invitation';

  @override
  String get inviteLegacy => 'I have details from an older invitation';

  @override
  String get inviteWrongCode =>
      'This code is not an invitation to join Arveil.';

  @override
  String get inviteOffline =>
      'Could not connect to the server. Check your connection and try again; confirmed progress is kept.';

  @override
  String get inviteNotAllowed =>
      'Your account cannot invite people to this server. Ask its administrator for an invitation. Sharing the download alone does not grant access.';

  @override
  String get inviteUnavailable =>
      'This invitation has expired or was revoked. Ask the inviter for a new one.';

  @override
  String get inviteAlreadyUsed =>
      'This invitation was already accepted on another profile or device. Continue there or ask for a new one.';

  @override
  String get inviteOtherServer =>
      'This invitation belongs to another server. Your current profile is kept; ask for a link from the same server.';

  @override
  String get inviteOwn =>
      'This is your own invitation. Share it with the person you want to add.';

  @override
  String get inviteAnotherPending =>
      'Another invitation is already in progress. Continue it before opening a different one.';

  @override
  String get inviteOldServer =>
      'The server needs an update to use personal invitations. Ask its administrator to update it.';

  @override
  String get inviteNoKeys =>
      'Your account is connected, but the chat cannot open yet. Ask the inviter to open Arveil and sync, then continue.';

  @override
  String get inviteBusy =>
      'A temporary limit was reached. Wait a little and try again.';

  @override
  String get inviteStorage =>
      'Progress could not be saved. Check available storage and reopen the profile; keep Arveil’s data.';

  @override
  String get inviteFailed =>
      'The invitation could not be completed. Check that the link is complete and both apps are up to date.';

  @override
  String inviteExpires(String date) {
    return 'Expires: $date';
  }

  @override
  String inviteChecked(String date) {
    return 'Last checked: $date';
  }

  @override
  String inviteFrom(String name) {
    return '$name invites you to Arveil';
  }

  @override
  String inviteServer(String server) {
    return 'Server: $server';
  }

  @override
  String get invitePermissionDetails => 'Invitation permission details';

  @override
  String get invitePermissionHelp =>
      'If you administer this server, verify this full identity identifier before granting it owner permission on the server. This keeps your current account.';
}
