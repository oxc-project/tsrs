<script setup lang="ts">
import { ref } from "vue";
import Counter from "./Counter.vue";

const count = ref<number>(42);
</script>

<template>
  <section aria-label="Counter">
    <header>
      <span class="label"><img src="./mark.svg" width="20" alt="" />Vue + Oxc</span>
      <button class="reset" @click="count = 42">Reset</button>
    </header>
    <Counter :count="count" />
    <footer>
      <button class="minus" aria-label="Decrement" @click="count--">−</button>
      <button class="plus" aria-label="Increment" @click="count++">+</button>
    </footer>
  </section>
</template>

<style scoped>
section {
  width: min(380px, 92vw);
  padding: 24px;
  background: #fefffb;
  border: 1px solid #dce3d7;
  border-radius: 32px;
  box-shadow: 0 22px 50px -32px #274d3f66;
}
header,
footer,
.label {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
}
.label {
  font-weight: 650;
  letter-spacing: -0.03em;
}
button {
  font: inherit;
  cursor: pointer;
  touch-action: manipulation;
  border: none;
  color: inherit;
  border-radius: 16px;
  transition:
    transform 0.1s,
    filter 0.1s;
}
button:hover {
  filter: brightness(0.94);
}
button:active {
  transform: scale(0.96);
}
button:focus-visible {
  outline: 3px solid #338464;
  outline-offset: 4px;
}
.reset {
  background: #f1f4ee;
  padding: 9px 15px;
  font-size: 14px;
}
footer button {
  flex: 1;
  font:
    400 38px/1 Arial,
    sans-serif;
  height: 68px;
}
.minus {
  background: #e4f3e8;
}
.plus {
  background: #154c3e;
  color: white;
}
</style>
