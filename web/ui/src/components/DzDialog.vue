<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
import { ref, watch, onMounted } from "vue";
import { X } from "@lucide/vue";

const props = withDefaults(defineProps<{ title: string; description?: string; width?: "sm" | "md" | "lg" }>(), {
  width: "md",
});
const open = defineModel<boolean>("open", { required: true });
const dialog = ref<HTMLDialogElement>();

function sync() {
  const el = dialog.value;
  if (!el) return;
  if (open.value && !el.open) el.showModal();
  if (!open.value && el.open) el.close();
}
watch(open, sync);
onMounted(sync);
void props;
</script>

<template>
  <dialog
    ref="dialog"
    class="m-auto w-[calc(100%-2rem)] rounded-2xl border border-line bg-surface p-0 text-fg shadow-dz-lg backdrop:bg-overlay/50 backdrop:backdrop-blur-[2px] open:animate-dz-in"
    :class="{ sm: 'max-w-sm', md: 'max-w-lg', lg: 'max-w-2xl' }[width]"
    :aria-label="title"
    @close="open = false"
    @click.self="open = false"
  >
    <div class="flex items-start justify-between gap-4 border-b border-line px-6 py-5">
      <div>
        <h2 class="text-lg font-semibold tracking-tight">{{ title }}</h2>
        <p v-if="description" class="mt-1 text-sm text-fg-muted">{{ description }}</p>
      </div>
      <button class="-mr-2 rounded-md p-1.5 text-fg-subtle hover:bg-surface-2 hover:text-fg" aria-label="Close" @click="open = false">
        <X class="h-4 w-4" />
      </button>
    </div>
    <div v-if="$slots.default" class="px-6 py-5"><slot /></div>
    <div v-if="$slots.footer" class="flex justify-end gap-2 border-t border-line bg-surface-2/50 px-6 py-4">
      <slot name="footer" />
    </div>
  </dialog>
</template>
