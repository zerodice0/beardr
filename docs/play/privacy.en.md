# beardr Privacy Policy

Effective date: 2026-12-07

This policy explains what information the beardr Android app (package `io.github.zerodice0.beardr`) and the push relay operated by the developer handle. It is published at <https://zerodice0.github.io/beardr/play/privacy.en.html>. A Korean version is available: [beardr 개인정보처리방침](privacy.ko.md).

## 1. Who we are and what this covers

- Operator: zerodice0, the developer of beardr (individual developer)
- Contact: zerodice0@gmail.com

beardr is a client for viewing and typing into herdr panes that you run on your own computer. The app connects directly to the beardr gateway you install (your "host"). The only server the developer operates is a push relay that forwards notifications (`https://beardr-push-relay.zerodice0.workers.dev`).

This policy does not cover your host, the network you choose (such as Tailscale, or your own domain and reverse proxy), Android, or Google Play itself. Information they handle is governed by their operators' policies.

## 2. Summary

- beardr has no sign-up and no developer account.
- Terminal output, your input, and images you attach go only to your host. The developer never receives them.
- Notifications and crash reporting are off by default. The information in sections 5 and 6 is handled only if you turn them on.
- Notification content is encrypted on your host and decrypted only on your phone. Neither the push relay nor Firebase Cloud Messaging can read it.
- The demo ("데모 보기") only plays a recording bundled with the app. It does not connect to the network, and nothing you type in the demo is stored or sent.
- beardr does not use ads, the advertising ID, or Google Analytics, and does not sell any information.

## 3. Information stored only on your phone

The app stores the following on your phone. None of it is sent to the developer.

- Addresses and identifiers of hosts you add, and for hosts on the same LAN, the host's TLS public key fingerprint
- Device tokens issued by your hosts, encrypted with an Android Keystore key
- A device key that signs requests, kept in Android Keystore and not exportable
- The identifiers of the last host and pane you opened, key bar and display settings, and your crash reporting choice
- Notification registration state, the keys that decrypt notifications, and the tokens issued by the relay, encrypted with an Android Keystore key

This data is excluded from Android cloud backup and device-to-device transfer, and is removed when you uninstall the app.

When you scan a QR code, the app processes the camera image only on your phone. It does not store or send the image, and it asks for the camera permission only when you choose to scan a QR code.

## 4. Information sent to your host

When you connect to a host, the app sends the following to that host over TLS. The app does not use plain HTTP.

- The one-time secret or code you scan or enter when pairing, the device public key, and the device name "beardr Android"
- Signed requests, terminal input, and images you choose
- If you turn on notifications, the relay sending token and the public key and authentication secret used to encrypt notifications

When connecting to a host on the same LAN, the app checks that the host's key matches the TLS public key fingerprint confirmed during pairing.

This information is stored and processed on a host you control. The developer has no access to it. If you use a service that terminates TLS in the middle, such as Cloudflare Tunnel, that service can see your keystrokes and terminal output.

## 5. If you turn on notifications (optional)

When you turn on notifications for a host in Settings:

1. The app gets an FCM registration token from Firebase Cloud Messaging (FCM). The Firebase SDK sends Google the Firebase installation ID, the app version, and similar data.
2. The app sends the FCM registration token to the developer's push relay (Cloudflare Workers). The relay issues a sending token, a management token, and a random registration ID.
3. Your host encrypts each notification, which contains a pane name and state, to a key on your phone and sends it to the relay. The relay forwards the ciphertext to your phone through FCM.
4. Your phone decrypts the notification and shows it. Whether its content appears on the lock screen follows Android's lock screen notification settings. If you choose to hide sensitive content, the lock screen shows only "beardr · 알림" (beardr notification).

For notification registrations, the relay database (Cloudflare D1) stores only:

- SHA-256 hashes of the sending and management tokens
- The encrypted FCM registration token and the random registration ID
- The registration date and last-used date (UTC dates) and a per-minute send counter
- Daily counters used to limit abuse: a pseudonymous value for the IP address range, made with a key that changes every day; counts per network operator number (ASN); and a total count

The relay also caches, encrypted in the same database, the Google OAuth access token it uses to send notifications through FCM. This token is issued to the developer's Firebase service account and contains no information about you.

The relay does not store notification ciphertext, original IP addresses, or User-Agent strings in its database. Its error logs do not include tokens, request headers, or request bodies. While handling a request, however, Cloudflare processes the IP address of your phone or host, the User-Agent, and the time and size of the request. FCM processes the FCM registration token, the ciphertext, and delivery metadata.

## 6. If you agree to crash reporting (optional)

Crash reports are sent to Firebase Crashlytics only if you agree on the first-run screen or in Settings.

- App crash reports: stack traces, app state at the time of the crash, device information such as model and OS version, a Crashlytics installation UUID, and the Firebase installation ID. The Firebase Sessions SDK also sends session data such as the app version, device information, and when the app came to the foreground.
- Native crash reports (separate consent): a minidump in addition to the above. A minidump contains part of the process memory, such as the stack, so it may include terminal content, host addresses, or tokens.

The app does not add a user ID, terminal content, host addresses, or tokens to crash reports. When you withdraw consent, reports that have not been sent yet are deleted.

## 7. Diagnostics you share yourself

The app's interface is currently in Korean. "진단 정보 공유" (Share diagnostics) opens the Android share sheet and passes a diagnostic text to the app you pick. The text contains only predefined error codes and HTTP status codes, the app version, the Android API level, the ABI, and the reasons and times of previous app exits. It does not contain tokens, codes, or addresses. The app never sends this text to the developer automatically.

## 8. Why we process information

| Information | Purpose |
|---|---|
| FCM registration token, Firebase installation ID, relay registration | Deliver the pane notifications you turned on |
| Daily pseudonymous IP range values and per-ASN counts | Limit mass registrations that would exhaust the relay's free quota |
| Crash reports and session data | Find and fix app errors |

This information is not used for advertising, profiling, or marketing.

## 9. Retention

| Information | Retention |
|---|---|
| Relay registration that never delivered a notification | Expires from the UTC date three days after creation (48 to 72 hours) |
| Relay registration that has delivered a notification | Expires 90 days after it was last used |
| Relay registration after you turn off notifications or remove the host | Deleted as soon as the app asks. If the request fails because of a network error, the app retries |
| Expired registrations and past daily counters | Removed by an hourly cleanup job. Removal may be delayed if many registrations expire at once |
| Deleted database rows | May remain in Cloudflare D1 point-in-time recovery (Time Travel) for up to 7 days |
| Relay error logs | Kept in Cloudflare Workers Logs for up to 7 days. They contain no tokens or IP addresses |
| Firebase installation ID (FCM) | When notifications are off for every host, the app asks Firebase to delete the FCM token and the Firebase installation ID. Firebase removes the data from live and backup systems within 180 days of the request. If you uninstall the app without turning off notifications, the app cannot make this request |
| Crashlytics crash reports | Firebase keeps them for 90 days before starting deletion. Minidumps are stored only while they are processed |

Retention of information that Cloudflare and Google process for their own operations follows their policies.

## 10. Service providers

| Company | Service | Information processed |
|---|---|---|
| Cloudflare, Inc. | Workers and D1 (push relay) | Relay data in section 5, IP addresses and request metadata |
| Google LLC | Firebase Cloud Messaging, Firebase Installations | FCM registration token, Firebase installation ID, encrypted notifications, delivery metadata |
| Google LLC | Firebase Crashlytics, Firebase Sessions | Crash reports and session data in section 6 |

These providers may process information on servers outside your country. See the privacy policies of [Cloudflare](https://www.cloudflare.com/privacypolicy/), [Google](https://policies.google.com/privacy), and [Firebase](https://firebase.google.com/support/privacy). The developer does not provide or sell information to any other third party.

## 11. Your choices

- **Turn off notifications:** Turning off notifications for a host in Settings deletes its relay registration and the host's sending permission. When notifications are off for every host, the app also asks Firebase to delete the FCM token and the Firebase installation ID. You can also revoke the notification permission for beardr in Android settings.
- **Turn off crash reporting:** Tap "크래시 보고 모두 끄기" (Turn off all crash reporting) in Settings. Unsent reports are deleted, and the app may need to restart.
- **Remove a host:** Removing a host from the host list deletes its credentials from your phone, asks the host to revoke the device, and deletes that host's relay registration. You can also revoke the device on the host with `beardr-gateway devices revoke <device ID>`.
- **Uninstall the app:** Everything stored on your phone is deleted. Relay registrations expire after the periods in section 9. To also delete the FCM token and the Firebase installation ID, turn off notifications for every host before uninstalling.
- **Deletion requests and questions:** Contact zerodice0@gmail.com. The developer has no information that links a relay registration or crash report to a person, so finding a specific record may require your help.

## 12. Security

- Traffic between the app, the relay, and Firebase is encrypted with HTTPS.
- Notification content is encrypted to a per-host key using RFC 8291.
- The relay stores tokens as hashes and the FCM registration token as AES-256-GCM ciphertext.
- Device keys are kept in Android Keystore and cannot be exported.

## 13. Children

beardr is not directed at children, and we do not knowingly collect information from children.

## 14. Changes

If the information we handle or how we handle it changes, we will update this page and its effective date. The change history is available in the repository's commit log.
