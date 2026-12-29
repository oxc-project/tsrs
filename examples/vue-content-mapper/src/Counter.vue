<script setup lang="ts">
defineProps<{ count: number }>();
</script>

<template>
  <output :class="$style.value" aria-live="polite">{{ count.toFixed(0) }}</output>
</template>

<style module>
.value {
  display: block;
  padding: 36px 0 46px;
  text-align: center;
  font: 600 clamp(62px, 24vw, 116px)/1.1 system-ui;
  letter-spacing: -0.065em;
  font-variant-numeric: tabular-nums;
  overflow-wrap: anywhere;
}
</style>
