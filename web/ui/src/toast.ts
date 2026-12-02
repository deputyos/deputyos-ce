// SPDX-License-Identifier: Apache-2.0
import { reactive } from "vue";

export type ToastTone = "info" | "success" | "error";
export interface Toast {
  id: number;
  message: string;
  tone: ToastTone;
}

export const toasts = reactive<Toast[]>([]);
let next = 1;

export function toast(message: string, tone: ToastTone = "info", ms = tone === "error" ? 7000 : 4200) {
  const id = next++;
  toasts.push({ id, message, tone });
  setTimeout(() => dismissToast(id), ms);
  return id;
}

export function dismissToast(id: number) {
  const index = toasts.findIndex((t) => t.id === id);
  if (index >= 0) toasts.splice(index, 1);
}
