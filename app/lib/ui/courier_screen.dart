import 'package:flutter/material.dart';

import 'file_card.dart' show byteSize;
import 'model.dart';
import 'store.dart';
import 'theme.dart';

class CourierScreen extends StatelessWidget {
  const CourierScreen({super.key, required this.store, required this.dialog});
  final Store store;
  final CourierDialog dialog;

  static String _size(int bytes) => byteSize(bytes, binaryLabel: true);

  @override
  Widget build(BuildContext context) {
    final state = store.state;
    final core = state.core;
    final budget = core.courierBytes;
    final used = core.courierUsed;
    final ready =
        !state.savingCouriers &&
        core.hasStorageSettings &&
        state.memberScope == dialog.scope &&
        state.coreStopped == null;
    final destination = dialog.destination;
    return SingleChildScrollView(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        spacing: 12,
        children: [
          if (state.savingCouriers)
            Semantics(liveRegion: true, child: const Text('Saving…'))
          else if (!ready)
            const Text('Settings are unavailable for this profile.')
          else if (state.courierError case final error?)
            Semantics(liveRegion: true, child: Text(error)),
          if (destination == null && core.sharingBytes != null) ...[
            _HistorySharing(store: store, dialog: dialog, ready: ready),
            if (core.hasCouriers) ...[
              const Divider(),
              const Text(
                'Offline delivery',
                style: TextStyle(fontWeight: FontWeight.bold),
              ),
            ],
          ],
          if (core.hasCouriers) ...[
            if (destination != null)
              Text(
                'To \u2068${state.networkAccountName(destination.substring(1))}\u2069',
                style: const TextStyle(fontWeight: FontWeight.bold),
              ),
            const Text(
              'When a recipient is offline, up to two couriers can hold encrypted copies of your DMs for up to 14 days.',
            ),
            if (dialog.offer != null)
              const Text(
                'Couriers deliver the file offer. The file downloads directly when a device with a copy is online.',
              ),
            const Text(
              'Couriers see who messages whom, which devices are involved, timing and padded message size, but can’t read your text. Up to four devices may see these details if some decline.',
            ),
            const Text(
              'Couriers see pickup activity. Delays may suggest a full inbox or a block. Someone who later gets a recipient’s device key could read saved copies.',
            ),
            const Text(
              'Delivery is confirmed when you next connect directly. There are no read receipts.',
            ),
            if (destination != null) ...[
              const Text(
                'Your choice applies to future DMs on this profile. Change it in Direct messages.',
              ),
              Wrap(
                spacing: Lalia.gap,
                runSpacing: Lalia.gap,
                children: [
                  FilledButton(
                    onPressed: ready
                        ? () => store.dispatch(UseCouriers(dialog, true))
                        : null,
                    child: const Text('Send with couriers'),
                  ),
                  OutlinedButton(
                    onPressed: ready
                        ? () => store.dispatch(UseCouriers(dialog, false))
                        : null,
                    child: const Text('Send directly only'),
                  ),
                ],
              ),
            ] else ...[
              SwitchListTile(
                contentPadding: EdgeInsets.zero,
                title: const Text('Allow offline couriers for my DMs'),
                value: core.useCouriers,
                onChanged: ready
                    ? (enabled) => store.dispatch(UseCouriers(dialog, enabled))
                    : null,
              ),
              const Text(
                'Turning this off stops new deposits. Copies already sent can still be picked up.',
              ),
              if (budget != null) ...[
                const Divider(),
                const Text(
                  'Temporary courier storage',
                  style: TextStyle(fontWeight: FontWeight.bold),
                ),
                const Text(
                  'Choose a storage limit to volunteer this device. Turning storage off deletes all courier copies here.',
                ),
                Text(
                  used == null
                      ? 'Storage unavailable'
                      : budget == 0
                      ? 'Storage off'
                      : '${_size(used)} of ${_size(budget)} used',
                ),
                Wrap(
                  spacing: Lalia.gap,
                  runSpacing: Lalia.gap,
                  children: [
                    for (final mb in [16, 64, 256])
                      ChoiceChip(
                        label: Text('$mb MiB'),
                        selected: budget == mb << 20,
                        onSelected:
                            ready &&
                                used != null &&
                                used <= mb << 20 &&
                                core.networkReadOnly == null
                            ? (selected) {
                                if (selected) {
                                  store.dispatch(
                                    CourierStorage(dialog, mb << 20),
                                  );
                                }
                              }
                            : null,
                      ),
                  ],
                ),
                if (budget > 0 || core.courierWarning)
                  OutlinedButton(
                    onPressed: ready
                        ? () => store.dispatch(CourierStorage(dialog, 0))
                        : null,
                    child: const Text('Turn off and delete courier copies'),
                  ),
                if (budget > 0 && core.courierWarning)
                  OutlinedButton(
                    onPressed: ready
                        ? () => store.dispatch(DiscardDamagedCouriers(dialog))
                        : null,
                    child: const Text('Discard damaged courier files'),
                  ),
              ],
            ],
          ],
        ],
      ),
    );
  }
}

class _HistorySharing extends StatelessWidget {
  const _HistorySharing({
    required this.store,
    required this.dialog,
    required this.ready,
  });
  final Store store;
  final CourierDialog dialog;
  final bool ready;

  static String _size(int bytes) => bytes == 0
      ? '0 MB'
      : bytes < 1000000
      ? byteSize(bytes)
      : '${(bytes / 1000000).toStringAsFixed(bytes % 1000000 == 0 ? 0 : 1)} MB';

  @override
  Widget build(BuildContext context) {
    final core = store.state.core;
    final limit = core.sharingBytes!;
    final used = core.sharingUsed;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: Lalia.gap,
      children: [
        const Text(
          'History sharing',
          style: TextStyle(fontWeight: FontWeight.bold),
        ),
        if (core.privateHistoryPartial)
          const Text(
            'Some earlier DMs are missing or locked. Another online device or your recovery code may help.',
          ),
        const Text(
          'Keep encrypted history for other members on this device. You can see the owner, device, order and approximate size, but can’t read the messages.',
        ),
        Wrap(
          spacing: Lalia.gap,
          runSpacing: Lalia.gap,
          children: [
            for (final mb in [0, 100, 500, 1000, 10000])
              ChoiceChip(
                label: Text(
                  mb == 0
                      ? 'Off'
                      : mb < 1000
                      ? '$mb MB'
                      : '${mb ~/ 1000} GB',
                ),
                selected: limit == mb * 1000000,
                onSelected:
                    ready &&
                        (mb * 1000000 <= limit ||
                            used != null && core.networkReadOnly == null)
                    ? (selected) {
                        if (selected) {
                          store.dispatch(HistorySharing(dialog, mb * 1000000));
                        }
                      }
                    : null,
              ),
          ],
        ),
        Text(
          used == null
              ? 'History sharing paused. Check free space and permissions on network.copies, then reopen Lalia.'
              : limit == 0
              ? '${_size(used)} stored. Off stops new copies.'
              : '${_size(used)} of ${_size(limit)} used',
        ),
        if (core.sharingUnreadable > 0)
          Text(
            core.sharingUnreadable == 1
                ? '1 stored copy is unreadable.'
                : '${core.sharingUnreadable} stored copies are unreadable.',
          ),
        if (core.sharingReview case final review?) ...[
          const Text(
            'Existing copies remain available unless you free the space. Members may lose a backup copy. Your own history stays on this device.',
          ),
          OutlinedButton(
            onPressed: ready
                ? () => store.dispatch(FreeHistoryCopies(dialog, review))
                : null,
            child: Text('Free ${_size(used!)} of stored copies'),
          ),
        ],
        if (core.alwaysOn case final copies?) ...[
          const Divider(),
          const Text(
            'Always-on copies',
            style: TextStyle(fontWeight: FontWeight.bold),
          ),
          if (copies.conflict)
            const Text(
              'Conflicting selections. Ask the founder to confirm the always-on devices.',
            ),
          Text(switch (copies.state) {
            'unconfigured' => 'No always-on store is selected.',
            'waiting' => 'Waiting for an always-on copy',
            'covered' =>
              'An always-on copy is confirmed for each eligible DM on this device.',
            'idle' => 'No DMs to copy from this device.',
            _ => 'Always-on coverage is unavailable.',
          }),
          for (final (i, host) in copies.stores.indexed)
            Builder(
              builder: (context) {
                final status = switch (host.status) {
                  'checking' => 'Checking…',
                  'online' => 'Online',
                  'offline' => 'Offline',
                  'off' => 'Storage off',
                  'full' => 'Full',
                  'almost_full' => 'Almost full',
                  _ => 'Unavailable',
                };
                final usage = switch ((host.used, host.limit)) {
                  (final used?, final limit?) =>
                    ' · At least ${_size(used)} of ${_size(limit)} used',
                  _ => '',
                };
                return Text('Device ${i + 1} · $status$usage');
              },
            ),
        ],
      ],
    );
  }
}
