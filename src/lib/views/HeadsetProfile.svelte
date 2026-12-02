<script lang="ts">
  import { onMount } from "svelte";
  import * as api from "$lib/api";
  import { configStore } from "$lib/stores/config.svelte";
  import { connectionLabel } from "$lib/device-ui";
  import type { Device, FeatureInfo, HeadsetProfile } from "$lib/types";

  let { device }: { device: Device } = $props();
  let profile = $state<HeadsetProfile | null>(null);
  let busy = $state(false);
  let error = $state("");
  let infoError = $state("");
  let status = $state("");
  let features = $state<FeatureInfo[]>([]);
  let featureError = $state("");

  async function showFeatures(event: Event) {
    if (!(event.currentTarget as HTMLDetailsElement).open) return;
    try {
      features = await api.getDeviceFeatures(device.id);
      featureError = "";
    } catch (e) {
      features = [];
      featureError = api.errorMessage(e);
    }
  }
  const saved = $derived(configStore.active?.devices[device.id]);
  const savedParts = $derived([
    saved?.g522PlaybackEq && "headphone EQ", saved?.g522MicrophoneEq && "microphone EQ",
    saved?.g522Voice && "voice settings",
  ].filter(Boolean).join(", "));

  async function readInfo() {
    try {
      profile = await api.getHeadsetProfile(device.id);
      infoError = "";
    } catch (e) {
      profile = null;
      infoError = api.errorMessage(e);
    }
  }

  onMount(() => { void readInfo(); });

  async function copy(toHeadset: boolean) {
    const selected = configStore.active;
    if (!selected || busy) return;
    busy = true;
    error = "";
    status = "";
    try {
      if (toHeadset) {
        await api.applyHeadsetProfile(device.id, selected.id);
        status = "Copied to the headset and verified by reading its audio settings.";
      } else {
        configStore.apply(await api.captureHeadsetProfile(device.id, selected.id));
        status = `Headset audio saved in “${selected.name}”.`;
      }
      await readInfo();
    } catch (e) {
      error = api.errorMessage(e);
    } finally {
      busy = false;
    }
  }
</script>

<section class="settings">
  <h1>Headset settings</h1>
  <section class="card">
    <h2 class="section-title">Onboard profile</h2>
    <dl>
      <div><dt>Connection</dt><dd>{connectionLabel(device.connection)}</dd></div>
      <div><dt>Protocol</dt><dd>Centurion</dd></div>
      {#if device.battery}<div><dt>Battery</dt><dd>{device.battery.percentage}%</dd></div>{/if}
      {#if profile}
        <div><dt>Active profile</dt><dd>{profile.name} ({profile.index + 1} of {profile.count})</dd></div>
        <div><dt>Settings checksum</dt><dd><code>{profile.checksum.toString(16).padStart(8, "0").toUpperCase()}</code></dd></div>
      {/if}
    </dl>
    <p class="hint">To check a dual boot, compare the settings checksum before and after switching systems.</p>
    {#if infoError}<p role="alert">{infoError}</p>{/if}
    <button disabled={busy} onclick={readInfo}>Read onboard profile</button>
    <details ontoggle={showFeatures}>
      <summary>Centurion features</summary>
      {#if featureError}<p role="alert">{featureError}</p>{/if}
      {#each features as feature (feature.index)}
        <div><code>{feature.id}</code> · {feature.name}</div>
      {/each}
    </details>
  </section>
  <section class="card">
    <h2 class="section-title">Copy audio settings</h2>
    <p>OpenGHub profile: <strong>{configStore.active?.name ?? "—"}</strong></p>
    <p>{savedParts ? `Saved here: ${savedParts}.` : "Save the headset’s current audio settings here, or import a G HUB settings.db in Settings."}</p>
    <div class="actions">
      <button disabled={busy || !configStore.active} onclick={() => copy(false)}>Copy headset to profile</button>
      <button class="primary" disabled={busy || !savedParts} onclick={() => copy(true)}>Copy profile to headset</button>
    </div>
    {#if status}<p role="status">{status}</p>{/if}
    {#if error}<p role="alert">{error}</p>{/if}
  </section>
</section>

<style>
  .settings { overflow: auto; width: 100%; max-width: 860px; padding: 8px 18px 24px; }
  h1 { font-size: 24px; margin-bottom: 16px; }
  .card { padding: 20px; margin-bottom: 16px; }
  h2 { margin-bottom: 14px; }
  dl { display: grid; gap: 8px; }
  dl > div { display: grid; grid-template-columns: minmax(140px, 30%) 1fr; }
  dt, p { color: var(--text-dim); }
  .hint { margin-top: 12px; }
  details { margin-top: 16px; }
  summary { cursor: pointer; color: var(--text-label); }
  p + p { margin-top: 6px; }
  .actions { display: flex; flex-wrap: wrap; gap: 10px; }
  button { background: var(--surface-3); padding: 8px 14px; border-radius: var(--radius-sm); margin-top: 14px; }
  button:disabled { opacity: .5; cursor: default; }
  .primary { background: var(--accent); color: #000; font-weight: 600; }
  [role="alert"] { color: var(--danger); margin-top: 12px; }
  [role="status"] { color: var(--text); margin-top: 12px; }
</style>
