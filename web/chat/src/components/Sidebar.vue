<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref } from "vue";
import { useI18n } from "vue-i18n";
import { Ellipsis, LockKeyhole, PanelLeftClose, Pencil, SquarePen, Trash2 } from "@lucide/vue";
import DzButton from "@deputyos-ce/ui/src/components/DzButton.vue";
import DzDialog from "@deputyos-ce/ui/src/components/DzDialog.vue";
import DzLogo from "@deputyos-ce/ui/src/components/DzLogo.vue";
import { state, newChat, rename, remove, select } from "../store";
import { age, type Age } from "../lib/format";
import type { Conversation } from "../api";

const props = defineProps<{ open: boolean; overlay: boolean }>();
const emit = defineEmits<{ close: [] }>();
const { t } = useI18n();

const groups = computed(() => {
  const order: Age[] = ["today", "yesterday", "week", "older"];
  const now = new Date();
  const buckets = new Map<Age, Conversation[]>();
  for (const conv of state.conversations) {
    const key = age(conv.updated_at, now);
    buckets.set(key, [...(buckets.get(key) ?? []), conv]);
  }
  return order.filter((k) => buckets.has(k)).map((k) => ({ key: k, items: buckets.get(k)! }));
});

const title = (c: Conversation) => c.title.trim() || t("sidebar.untitled");

// The ⋯ menu.
const menuFor = ref<string | null>(null);
async function toggleMenu(id: string) {
  menuFor.value = menuFor.value === id ? null : id;
  if (!menuFor.value) return;
  await nextTick();
  document.querySelector<HTMLElement>('[role="menu"] [role="menuitem"]')?.focus();
}
function onDocument(event: Event) {
  if (!(event.target as Element).closest?.("[data-menu]")) menuFor.value = null;
}
function onKey(event: KeyboardEvent) {
  if (event.key === "Escape") {
    if (menuFor.value) menuFor.value = null;
    else if (props.overlay && props.open) emit("close");
  }
}
onMounted(() => {
  document.addEventListener("pointerdown", onDocument);
  document.addEventListener("keydown", onKey);
});
onUnmounted(() => {
  document.removeEventListener("pointerdown", onDocument);
  document.removeEventListener("keydown", onKey);
});

// Renaming in place.
const editing = ref<string | null>(null);
const draft = ref("");
const input = ref<HTMLInputElement[]>([]);
async function startRename(conv: Conversation) {
  menuFor.value = null;
  editing.value = conv.id;
  draft.value = conv.title;
  await nextTick();
  input.value[0]?.focus();
  input.value[0]?.select();
}
function finishRename(save: boolean) {
  const id = editing.value;
  editing.value = null;
  if (save && id) void rename(id, draft.value);
}

// Deleting, after confirmation.
const confirming = ref<Conversation | null>(null);
const confirmOpen = computed({
  get: () => !!confirming.value,
  set: (v) => {
    if (!v) confirming.value = null;
  },
});
function askDelete(conv: Conversation) {
  menuFor.value = null;
  confirming.value = conv;
}
async function confirmDelete() {
  const conv = confirming.value;
  confirming.value = null;
  if (conv) await remove(conv.id);
}
</script>

<template>
  <Transition
    enter-from-class="opacity-0"
    leave-to-class="opacity-0"
    enter-active-class="transition-opacity duration-200"
    leave-active-class="transition-opacity duration-150"
  >
    <div v-if="overlay && open" class="fixed inset-0 z-30 bg-overlay/40 backdrop-blur-[2px]" aria-hidden="true" @click="emit('close')" />
  </Transition>
  <Transition
    :enter-from-class="overlay ? '-translate-x-full rtl:translate-x-full' : 'opacity-0'"
    :leave-to-class="overlay ? '-translate-x-full rtl:translate-x-full' : 'opacity-0'"
    enter-active-class="transition duration-200 ease-out"
    leave-active-class="transition duration-150 ease-in"
  >
    <aside
      v-if="open"
      id="conversations"
      class="flex w-[17rem] shrink-0 flex-col bg-bg"
      :class="overlay ? 'fixed inset-y-0 start-0 z-40 w-[min(20rem,86vw)] border-e border-line shadow-dz-lg' : 'relative'"
      :aria-label="t('sidebar.conversations')"
    >
      <div class="flex h-14 items-center gap-2.5 pe-2 ps-4">
        <span class="rounded-[7px] dark:ring-1 dark:ring-line-strong"><DzLogo :size="26" class="block" /></span>
        <span class="dz-display flex-1 truncate text-[15px] font-semibold tracking-tight">deputyOS</span>
        <button
          class="grid h-9 w-9 place-items-center rounded-lg text-fg-muted transition-colors hover:bg-surface-2 hover:text-fg"
          :aria-label="t('sidebar.hide')"
          :title="t('sidebar.hide')"
          aria-controls="conversations"
          aria-expanded="true"
          @click="emit('close')"
        >
          <PanelLeftClose class="h-[18px] w-[18px] rtl:-scale-x-100" />
        </button>
      </div>

      <div class="px-3 pb-2">
        <button
          class="group flex h-10 w-full items-center gap-2.5 rounded-xl border border-line bg-surface px-3 text-[14px] font-medium text-fg shadow-sm transition-[border-color,box-shadow] hover:border-line-strong hover:shadow-dz"
          data-testid="new-chat"
          @click="newChat"
        >
          <SquarePen class="h-4 w-4 text-accent" />
          {{ t("sidebar.newChat") }}
        </button>
      </div>

      <nav class="dz-scroll min-h-0 flex-1 overflow-y-auto px-2 pb-3" :aria-label="t('sidebar.conversations')">
        <p v-if="state.conversationsLoaded && !state.conversations.length" class="px-3 py-6 text-center text-[13px] text-fg-subtle">
          {{ t("sidebar.empty") }}
        </p>
        <section v-for="group in groups" :key="group.key" class="mt-3 first:mt-1">
          <h2 class="px-3 pb-1 pt-1 text-[11.5px] font-semibold uppercase tracking-[0.06em] text-fg-subtle">{{ t(`sidebar.${group.key}`) }}</h2>
          <ul>
            <li v-for="conv in group.items" :key="conv.id" class="group relative" data-menu>
              <div v-if="editing === conv.id" class="px-1 py-0.5">
                <input
                  ref="input"
                  v-model="draft"
                  class="h-9 w-full rounded-lg border border-accent bg-surface px-2.5 text-[14px] text-fg outline-none ring-4 ring-accent/15"
                  :aria-label="t('sidebar.renameLabel')"
                  maxlength="200"
                  @keydown.enter.prevent="finishRename(true)"
                  @keydown.esc.prevent.stop="finishRename(false)"
                  @blur="finishRename(true)"
                />
              </div>
              <template v-else>
                <button
                  class="flex h-9 w-full items-center rounded-lg pe-9 ps-3 text-start text-[14px] transition-colors"
                  :class="
                    state.currentId === conv.id
                      ? 'bg-surface-3/70 font-medium text-fg'
                      : 'text-fg-muted hover:bg-surface-2 hover:text-fg'
                  "
                  :aria-current="state.currentId === conv.id ? 'page' : undefined"
                  data-testid="conversation"
                  @click="select(conv.id)"
                >
                  <span class="truncate" dir="auto">{{ title(conv) }}</span>
                </button>
                <button
                  class="absolute end-1 top-1/2 grid h-7 w-7 -translate-y-1/2 place-items-center rounded-md text-fg-subtle transition hover:bg-surface hover:text-fg focus-visible:opacity-100 group-hover:opacity-100 [@media(hover:none)]:opacity-100"
                  :class="menuFor === conv.id || state.currentId === conv.id ? 'opacity-100' : 'opacity-0'"
                  :aria-label="t('sidebar.actions', { title: title(conv) })"
                  aria-haspopup="menu"
                  :aria-expanded="menuFor === conv.id"
                  data-testid="conversation-menu"
                  @click.stop="toggleMenu(conv.id)"
                >
                  <Ellipsis class="h-4 w-4" />
                </button>
                <div
                  v-if="menuFor === conv.id"
                  role="menu"
                  class="absolute end-1 top-9 z-20 w-44 animate-dz-in rounded-xl border border-line bg-surface p-1 shadow-dz-lg"
                >
                  <button
                    role="menuitem"
                    class="flex h-9 w-full items-center gap-2.5 rounded-lg px-2.5 text-[13.5px] text-fg hover:bg-surface-2"
                    @click="startRename(conv)"
                  >
                    <Pencil class="h-4 w-4 text-fg-muted" />{{ t("sidebar.rename") }}
                  </button>
                  <button
                    role="menuitem"
                    class="flex h-9 w-full items-center gap-2.5 rounded-lg px-2.5 text-[13.5px] text-danger hover:bg-danger-soft"
                    @click="askDelete(conv)"
                  >
                    <Trash2 class="h-4 w-4" />{{ t("sidebar.delete") }}
                  </button>
                </div>
              </template>
            </li>
          </ul>
        </section>
      </nav>

      <p class="flex items-center gap-2 border-t border-line/70 px-4 py-3 text-[12px] text-fg-subtle">
        <LockKeyhole class="h-3.5 w-3.5 shrink-0" />
        <span class="truncate">{{ t("sidebar.privateNote") }}</span>
      </p>
    </aside>
  </Transition>

  <DzDialog v-model:open="confirmOpen" :title="t('sidebar.deleteTitle')" width="sm">
    <p class="text-sm text-fg-muted">{{ t("sidebar.deleteBody", { title: confirming ? title(confirming) : "" }) }}</p>
    <template #footer>
      <DzButton @click="confirming = null">{{ t("sidebar.cancel") }}</DzButton>
      <DzButton variant="danger" data-testid="confirm-delete" @click="confirmDelete">{{ t("sidebar.delete") }}</DzButton>
    </template>
  </DzDialog>
</template>
