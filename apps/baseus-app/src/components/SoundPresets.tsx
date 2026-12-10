import { For, Show } from 'solid-js';
import AudioLines from 'lucide-solid/icons/audio-lines';
import Orbit from 'lucide-solid/icons/orbit';
import Switch from './Switch';
import type { BassBoost, EqPresetInfo } from '../lib/tauri';

/** Decorative bar patterns, cycled across however many presets a model offers. */
const BARS: number[][] = [
  [50, 55, 60, 55, 50],
  [100, 85, 55, 40, 35],
  [30, 60, 100, 80, 40],
  [35, 45, 55, 75, 100],
  [60, 80, 60, 45, 70],
  [85, 50, 65, 90, 55],
];

interface Props {
  /** Active preset ID (model-specific wire byte), an ID the model offers no
   *  button for (e.g. custom EQ set from the phone app), or null when the
   *  active preset is unknown (no readback yet / model without readback). */
  preset: number | null;
  /** Presets the connected model offers, in display order. */
  presets: EqPresetInfo[];
  onPreset: (id: number) => void;
  /** Bass-boost level count, or null when the model has none. */
  bassBoostLevels: number | null;
  bassBoost: BassBoost;
  onBassBoost: (next: BassBoost) => void;
  showSpatialAudio: boolean;
  spatialAudio: boolean;
  onSpatialAudio: (on: boolean) => void;
}

export default function SoundPresets(props: Props) {
  return (
    <section>
      <h2 class="section-title">Sound</h2>
      <div class="presets" role="radiogroup" aria-label="Sound preset">
        <For each={props.presets}>
          {(preset, i) => (
            <button
              class="card preset"
              classList={{ active: props.preset === preset.id }}
              role="radio"
              aria-checked={props.preset === preset.id}
              onClick={() => props.onPreset(preset.id)}
            >
              <div class="preset-bars">
                <For each={BARS[i() % BARS.length]}>{(h) => <span style={{ height: `${h}%` }} />}</For>
              </div>
              <div class="preset-name">{preset.label}</div>
            </button>
          )}
        </For>
      </div>

      <Show when={props.bassBoostLevels || props.showSpatialAudio}>
        <div class="card rows sound-extras">
          <Show when={props.bassBoostLevels}>
            {(levels) => (
              <div class="row">
                <div class="row-icon" classList={{ on: props.bassBoost.enabled }}>
                  <AudioLines size={18} />
                </div>
                <div class="row-text">
                  <div class="row-title">Bass boost</div>
                </div>
                <BassChoice levels={levels()} value={props.bassBoost} onChange={props.onBassBoost} />
              </div>
            )}
          </Show>
          <Show when={props.showSpatialAudio}>
            <div class="row">
              <div class="row-icon" classList={{ on: props.spatialAudio }}>
                <Orbit size={18} />
              </div>
              <div class="row-text">
                <div class="row-title">Spatial audio</div>
                <div class="row-desc">Wider, more open sound</div>
              </div>
              <Switch on={props.spatialAudio} label="Spatial audio" onChange={props.onSpatialAudio} />
            </div>
          </Show>
        </div>
      </Show>
    </section>
  );
}

/// Off plus one button per level. Off keeps the level, as the earbuds do, so turning
/// boost back on restores it.
function BassChoice(p: { levels: number; value: BassBoost; onChange: (next: BassBoost) => void }) {
  const levels = () => Array.from({ length: p.levels }, (_, i) => i + 1);
  return (
    <div class="choice" role="radiogroup" aria-label="Bass boost">
      <button
        classList={{ active: !p.value.enabled }}
        role="radio"
        aria-checked={!p.value.enabled}
        onClick={() => p.value.enabled && p.onChange({ ...p.value, enabled: false })}
      >
        Off
      </button>
      <For each={levels()}>
        {(level) => {
          const active = () => p.value.enabled && p.value.level === level;
          return (
            <button
              class="num"
              classList={{ active: active() }}
              role="radio"
              aria-checked={active()}
              onClick={() => !active() && p.onChange({ enabled: true, level })}
            >
              {level}
            </button>
          );
        }}
      </For>
    </div>
  );
}
