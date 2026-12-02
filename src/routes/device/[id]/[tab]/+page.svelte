<script lang="ts">
  import { page } from "$app/state";
  import { deviceStore } from "$lib/stores/devices.svelte";
  import Assignments from "$lib/views/Assignments.svelte";
  import DeviceSettings from "$lib/views/DeviceSettings.svelte";
  import Lighting from "$lib/views/Lighting.svelte";
  import GameMode from "$lib/views/GameMode.svelte";
  import Sensitivity from "$lib/views/Sensitivity.svelte";
  import SteeringWheel from "$lib/views/SteeringWheel.svelte";
  import Pedals from "$lib/views/Pedals.svelte";
  import HeadsetAudio from "$lib/views/HeadsetAudio.svelte";
  import HeadsetProfile from "$lib/views/HeadsetProfile.svelte";
  import { isG522 } from "$lib/device-ui";

  const device = $derived(deviceStore.get(page.params.id!));
  const tab = $derived(page.params.tab);
</script>

{#if device}
  {#key `${device.id}:${tab}`}
    {#if isG522(device) && (tab === "playback" || tab === "microphone")}
      <HeadsetAudio {device} target={tab} />
    {:else if isG522(device)}
      <HeadsetProfile {device} />
    {:else if tab === "sensitivity"}
      <Sensitivity {device} />
    {:else if tab === "assignments"}
      <Assignments {device} />
    {:else if tab === "lighting"}
      <Lighting {device} />
    {:else if tab === "gamemode"}
      <GameMode {device} />
    {:else if tab === "wheel"}
      <SteeringWheel {device} />
    {:else if tab === "pedals"}
      <Pedals {device} />
    {:else}
      <DeviceSettings {device} />
    {/if}
  {/key}
{/if}
