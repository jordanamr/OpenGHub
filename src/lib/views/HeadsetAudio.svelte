<script lang="ts">
  import { onMount } from "svelte";
  import * as api from "$lib/api";
  import { ui } from "$lib/stores/ui.svelte";
  import type { Device, EqTarget, HeadsetEqualizer, HeadsetVoice, VoiceParameter } from "$lib/types";

  let { device, target }: { device: Device; target: EqTarget } = $props();
  let eq = $state<HeadsetEqualizer | null>(null);
  let voice = $state<HeadsetVoice | null>(null);
  let dirty = $state(false);
  let busy = $state(false);
  let error = $state("");
  let voiceError = $state("");

  async function loadVoice() {
    try {
      voice = await api.getHeadsetVoice(device.id);
      voiceError = "";
    } catch (e) {
      voice = null;
      voiceError = api.errorMessage(e);
    }
  }

  async function refresh() {
    busy = true;
    try {
      eq = await api.getHeadsetEq(device.id, target);
      dirty = false;
      error = "";
    } catch (e) {
      eq = null;
      error = api.errorMessage(e);
    }
    if (target === "microphone") await loadVoice();
    busy = false;
  }

  onMount(() => { void refresh(); });

  async function applyEq(event: SubmitEvent) {
    event.preventDefault();
    if (busy || !eq) return;
    busy = true;
    try {
      eq = await api.setHeadsetEq(device.id, target, $state.snapshot(eq));
      error = "";
      dirty = false;
      ui.toast("Equalizer applied and read back from the headset.", "success");
    } catch (e) {
      error = api.errorMessage(e);
    } finally {
      busy = false;
    }
  }

  async function editVoice(write: () => Promise<void>) {
    if (busy) return;
    busy = true;
    try {
      await write();
      await loadVoice();
    } catch (e) {
      await loadVoice();
      voiceError = api.errorMessage(e);
    } finally {
      busy = false;
    }
  }

  function setField(input: HTMLInputElement, p: VoiceParameter, feature?: number) {
    if (!input.reportValidity() || !Number.isFinite(input.valueAsNumber)) {
      input.value = String(displayValue(p, p.value));
      return;
    }
    const value = input.valueAsNumber * (p.key === "widthQ" ? 8 : 1);
    if (value === p.value) return;
    void editVoice(() => feature === undefined
      ? api.setHeadsetGain(device.id, value)
      : api.setHeadsetVoiceParameter(device.id, feature, p.key, value));
  }

  function displayValue(p: VoiceParameter, value: number) {
    return p.key === "widthQ" ? value / 8 : value;
  }
</script>

<section class="audio">
  <header>
    <h1>{target === "playback" ? "Headphone equalizer" : "Microphone"}</h1>
    <button class="secondary" disabled={busy} onclick={refresh}>{busy ? "Reading headset…" : dirty ? "Discard edits and reload" : "Read from headset"}</button>
  </header>
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#if eq}
    <form class="card" onsubmit={applyEq}>
      <h2 class="section-title">{target === "playback" ? "Parametric equalizer" : "Microphone equalizer"}</h2>
      <fieldset disabled={busy}>
        <div class="band headings" aria-hidden="true"><span>Band</span><span>Frequency (Hz)</span><span>Gain (dB)</span><span>Q</span></div>
        {#each eq.bands as band, i (i)}
          <div class="band">
            <span>{i + 1}</span>
            <input type="number" aria-label={'Band ' + (i + 1) + ' frequency (Hz)'} min={target === "microphone" ? 60 : 20} max="20000" required bind:value={band.frequency} oninput={() => dirty = true} />
            <div class="gain">
              <input type="range" min="-6" max="6" step="0.05" aria-label={'Band ' + (i + 1) + ' gain (dB)'} bind:value={band.gain_db} oninput={() => dirty = true} />
              <output>{band.gain_db > 0 ? "+" : ""}{band.gain_db}</output>
            </div>
            <input type="number" aria-label={'Band ' + (i + 1) + ' Q (zero for graphic EQ)'} min="0" max="7.96875" step="0.03125" required bind:value={band.q} oninput={() => dirty = true} />
          </div>
        {/each}
        {#if eq.preamp_db != null}<p class="preamp">Headset preamp: {eq.preamp_db} dB</p>{/if}
        <button class="primary" type="submit" disabled={!dirty}>Apply equalizer to headset</button>
      </fieldset>
    </form>
  {/if}
  {#if target === "microphone"}
    {#if voiceError}<p class="error" role="alert">{voiceError}</p>{/if}
    {#if voice}
      <section class="card">
        <h2 class="section-title">Microphone processing</h2>
        <fieldset disabled={busy}>
          <label class="parameter">Input gain (dB)
            <input type="number" required min={voice.gain.min} max={voice.gain.max} value={voice.gain.value} onchange={(e) => voice && setField(e.currentTarget, voice.gain)} />
          </label>
          {#each voice.modules as module (module.feature)}
            <div class="module">
              <label class="switch">
                <input type="checkbox" checked={module.enabled} onchange={(e) => {
                  const enabled = e.currentTarget.checked;
                  void editVoice(() => api.setHeadsetVoiceSwitch(device.id, module.feature, enabled));
                }} />
                {module.name}
              </label>
              {#if module.parameters.length}
                <details>
                  <summary>{module.name} parameters</summary>
                  <div class="fields">
                    {#each module.parameters as p (p.key)}
                      <label class="parameter">{p.key === "widthQ" ? "Bandwidth (Q)" : p.label}
                        <input type="number" required value={displayValue(p, p.value)} min={displayValue(p, p.min)} max={displayValue(p, p.max)}
                          step={p.key === "widthQ" ? 0.125 : 1} onchange={(e) => setField(e.currentTarget, p, module.feature)} />
                      </label>
                    {/each}
                  </div>
                </details>
              {/if}
            </div>
          {/each}
        </fieldset>
      </section>
    {/if}
  {/if}
</section>

<style>
  .audio { width: 100%; max-width: 1000px; overflow-y: auto; padding: 8px 18px 24px; }
  header { display: flex; align-items: center; justify-content: space-between; gap: 12px; margin-bottom: 16px; }
  h1 { font-size: 24px; }
  .card { padding: 18px 22px; margin-bottom: 16px; }
  h2 { margin-bottom: 16px; }
  fieldset { border: 0; min-width: 0; }
  .band { display: grid; grid-template-columns: 35px minmax(85px, 1fr) minmax(110px, 2fr) minmax(76px, 1fr); align-items: center; gap: 14px; padding: 5px 0; }
  .headings, summary { color: var(--text-dim); font-size: 13px; }
  .gain, .switch { display: flex; align-items: center; gap: 10px; }
  input { accent-color: var(--accent); }
  input[type="number"] { background: var(--surface-2); border: 1px solid var(--line); border-radius: 4px; padding: 5px 8px; width: 100%; }
  input[type="range"] { flex: 1; min-width: 0; }
  output { width: 40px; text-align: right; font-variant-numeric: tabular-nums; }
  button { padding: 8px 14px; border-radius: var(--radius-sm); }
  button:disabled { opacity: .5; cursor: default; }
  .secondary { background: var(--surface-2); }
  .primary { margin-top: 16px; background: var(--accent); color: #000; font-weight: 600; }
  .module { border-top: 1px solid var(--line); margin-top: 12px; padding-top: 12px; }
  .switch { font-weight: 600; }
  summary { cursor: pointer; margin: 8px 0 0 24px; }
  .fields { display: grid; grid-template-columns: repeat(auto-fit, minmax(150px, 1fr)); gap: 12px; margin-top: 10px; }
  .parameter { display: grid; gap: 4px; max-width: 240px; color: var(--text-label); }
  .error { color: var(--danger); margin-bottom: 12px; }
  .preamp { color: var(--text-dim); margin-top: 12px; }
</style>
