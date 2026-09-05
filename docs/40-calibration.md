# Firmware stick calibration — the NVS finetune block

Date: 2026-09-06. Companion: [00-overview.md](00-overview.md). Tooling
reference: dualshock-tools.github.io (web calibration; same 0x80/0x81
feature-report protocol our `calibrate` verbs speak).

## 1. What the block is

12 × u16 in the pad's NVS, per-unit factory-programmed (no universal
default — every stick pair differs). Field order:

```
LL LT RL RT  LR LB RR RB  LX LY RX RY
left stick : LL(left) LT(top) LR(right) LB(bottom), LX/LY centers
right stick: RL     RT     RR      RB,       RX/RY centers
```

The firmware maps raw ADC → reported coordinates across
`[edge..center]`; moving an edge toward the center makes the stick
reach 1.0 at less physical travel (outer saturation / dead zone);
moving it away requires more travel.

**This pad's hardware record** (see also
`%USERPROFILE%\.config\mdrv-ds\calibration-backup.toml`):

| Block            | Values                                                              |
| ---------------- | ------------------------------------------------------------------- |
| stored (dumped)  | `750, 808, 674, 846, 3373, 3357, 3330, 3329, 2031, 2079, 1978, 2012` |
| ringless raw     | `598, 687, 600, 724, 3488, 3452, 3424, 3472, 2031, 2079, 1978, 2012` |

Centers identical; the stored block was captured **with travel-limiting
inner rings mounted** — its range is ~90–95% of the ringless mechanical
range. With rings removed the stored block behaves as an accidental
~0.92 outer saturation.

## 2. Recipes

Outer saturation factor `k` (reach `k` of full travel → reported 1.0),
per edge: `new = center + k × (raw_edge − center)`.

Ringless 0.9 for this pad:

```toml
[calibration]
block = [741, 826, 738, 853, 3342, 3315, 3279, 3326, 2031, 2079, 1978, 2012]
```

Always compute from a FRESH dump (or known-current values), never from
a stale backup — and never chain applies (0.9 of an already-saturated
block compounds).

## 3. Workflow + gotchas

1. Pad must be on **USB** — the 0x80/0x81 feature reports fail over
   BTHENUM with error 87 (the calibration verbs speak the 64 B USB
   feature framing; BT wants the 547 B form — unwired).
2. `calibrate dump` → edit `[calibration]` in the config →
   `calibrate apply --yes` → `calibrate reboot` → verify with
   `monitor`.
3. The NVS can report **locked** (seen on this pad); if `apply` refuses,
   stop and investigate rather than retry-looping.
4. Firmware outer calibration composes with the shim's `[input]`
   outer_dz — set the shim's to `0` when using firmware saturation
   (avoid double-shaping; needs a game restart to reload).
5. Trade-off: pulling edges inward removes resolution at the rim —
   aim precision near center is unaffected.
6. **The ±0.99 artifact:** full deflection reports byte 255, and
   `(255-128)/128 = 0.992` — positive extremes read +0.99 forever under
   that classic formula (byte 256 would be needed) while negative
   extremes show exactly −1.00. This is the 8-bit encoding, not lost
   range; games treat 255 as full deflection. `monitor`/`buttons` use
   the symmetric `(v-127.5)/127.5` scale so both ends display ±1.00.
