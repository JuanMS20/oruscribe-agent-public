import { T } from "./i18n.js";
import { $, $$, fold, toast } from "./dom.js";
import { api } from "./api.js";
import { S, R } from "./state.js";
import { setView } from "./navegacion.js";
import { sendMessage, attachChatFile, setReplyBar, renderMessages, renderNotes, persistNote, openNote, getSaveTimer, setSaveTimer, invalidarNota, mostrarMensajesAnteriores } from "./views/team.js";
import { loadGoals, loadActivity, loadDecisions, renderPanel, answerBlockReason } from "./views/work.js";
import { openBrainCard, closeBrainCard } from "./views/brain.js";
import { desarmarAprobacion, repaintApprovals } from "./views/agent.js";
import { settingsClosed } from "./views/settings.js";

export function wireChat() {
$("#room-q").oninput = (e) => {
  const q = fold(e.target.value);
  $$("#room-list .room").forEach((r) => { r.style.display = fold(r.textContent).includes(q) ? "" : "none"; });
};
$("#room-input").oninput = (e) => { $("#room-send").disabled = !e.target.value.trim(); };
$("#room-input").onkeydown = (e) => { if (e.key === "Enter" && !e.shiftKey) { e.preventDefault(); sendMessage(); } };
$("#room-send").onclick = sendMessage;
$("#room-attach").onclick = () => $("#room-file").click();

// Emojis del compositor: una lista curada y fija, sin dependencias. El que se
// elige entra donde esté el cursor y el popover se cierra con un clic afuera.
const EMOJIS = "😀 😂 🥹 😍 😎 🤔 😅 😢 😤 😴 🤖 👍 👎 👏 🙌 🤝 💪 🙏 🔥 🚀 ✅ ❌ 💡 📌 📎 ⏰ 🎉 ❤️ 👀 🤩".split(" ");
const emojiWrap = $("#emoji-wrap");
function insertEmoji(e) {
  const input = $("#room-input");
  const ini = input.selectionStart ?? input.value.length;
  const fin = input.selectionEnd ?? ini;
  input.value = input.value.slice(0, ini) + e + input.value.slice(fin);
  const pos = ini + e.length;
  input.setSelectionRange(pos, pos);
  input.focus();
  input.dispatchEvent(new Event("input", { bubbles: true }));
}
$("#room-emoji").onclick = (ev) => {
  ev.stopPropagation();
  if (emojiWrap.style.display === "grid") { emojiWrap.style.display = "none"; return; }
  if (!emojiWrap.dataset.ready) {
    emojiWrap.innerHTML = EMOJIS.map((e) => '<button class="emoji" data-emoji="' + e + '">' + e + "</button>").join("");
    emojiWrap.dataset.ready = "1";
  }
  emojiWrap.style.display = "grid";
};
emojiWrap.onclick = (ev) => {
  const b = ev.target.closest("[data-emoji]");
  if (!b) return;
  insertEmoji(b.dataset.emoji);
  emojiWrap.style.display = "none";
};
document.addEventListener("mousedown", (e) => {
  if (emojiWrap.style.display === "grid" && !e.target.closest("#emoji-wrap") && !e.target.closest("#room-emoji")) emojiWrap.style.display = "none";
});
$("#room-file").onchange = (e) => { const f = e.target.files[0]; e.target.value = ""; if (f) attachChatFile(f); };
$("#room-back").onclick = () => setView("team");
document.addEventListener("click", (e) => {
  if (!e.target.closest("[data-retry-cargas]")) return;
  S.cargasFallidas.clear();
  loadGoals(true);
  loadActivity(true);
  loadDecisions(true);
  renderPanel();
});

$("#room-reply-x") && ($("#room-reply-x").onclick = () => { R.replyTarget = null; setReplyBar(false); });
document.addEventListener("click", (e) => {
  const mas = e.target.closest("[data-msgs-mas]");
  if (mas) { mostrarMensajesAnteriores(S.room); return; }
  const reply = e.target.closest("[data-reply]");
  if (reply) {
    R.replyTarget = reply.dataset.reply;
    const list = S.messages.get(S.room) || [];
    const msg = list.find((x) => x.id === R.replyTarget);
    $("#room-reply-t").textContent = msg ? ((msg.author ? msg.author.name : "") + ": " + (msg.body || "").slice(0, 60)) : R.replyTarget;
    setReplyBar(true);
    $("#room-input").focus();
    return;
  }
  const react = e.target.closest("[data-react]");
  if (react) {
    react.disabled = true;
    api("/api/messages/react", { method: "POST", body: JSON.stringify({ message: react.dataset.react, emoji: react.dataset.emoji || "👍" }) })
      .then(() => {
        const emoji = react.dataset.emoji || "👍";
        const lista = S.messages.get(S.room) || [];
        const msg = lista.find((x) => x.id === react.dataset.react);
        if (msg) {
          if (!Array.isArray(msg.reactions)) msg.reactions = [];
          const r = msg.reactions.find((x) => x && x.emoji === emoji);
          if (r) r.count = (r.count || 0) + 1;
          else msg.reactions.push({ emoji, count: 1 });
          if ($("#room-msgs")) renderMessages();
        }
        toast(emoji);
      })
      .catch((err) => { toast(err.message); react.disabled = false; });
    return;
  }
});

// El filtro de notas rehace la lista completa: se espera a que se deje de teclear.
let noteTimer = null;
$("#note-q").oninput = () => {
  clearTimeout(noteTimer);
  noteTimer = setTimeout(renderNotes, 150);
};
$("#note-new").onclick = () => {
  persistNote();
  openNote("n" + Date.now());
  $("#note-title").focus();
};
$("#note-back").onclick = () => { persistNote(); R.curNote = null; $("#v-notes").classList.remove("open"); renderNotes(); };
$("#note-del").onclick = () => $("#note-confirm").classList.add("on");
$("#note-del-no").onclick = () => $("#note-confirm").classList.remove("on");
$("#note-del-yes").onclick = async () => {
  const id = R.curNote;
  if (!id) return;
  const generacion = R.meGeneracion;
  invalidarNota();
  try {
    await api("/api/notes?id=" + encodeURIComponent(id), { method: "DELETE" });
  } catch (err) {
    // El servidor no borró la nota: se queda en la lista y se dice el error;
    // quitarla igual dejaba un estado que mentía hasta la próxima recarga.
    toast(err.message);
    return;
  }
  if (generacion !== R.meGeneracion) return;
  S.notes = S.notes.filter((n) => n.id !== id);
  R.curNote = null;
  $("#note-confirm").classList.remove("on");
  $("#v-notes").classList.remove("open");
  renderNotes();
};
$("#notes-items").addEventListener("click", (e) => {
  const card = e.target.closest("[data-note]");
  if (card) { persistNote(); openNote(card.dataset.note); }
});
["#note-title", "#note-body"].forEach((sel) => {
  $(sel).addEventListener("input", () => {
    $("#note-saved").textContent = T("notes.saving");
    clearTimeout(getSaveTimer());
    setSaveTimer(setTimeout(persistNote, 600));
  });
});

// Enter y Espacio activan lo que responde al clic pero no es un <button>:
// filas de tarea, tarjetas kanban y nodos del mapa. Sin esto, una persona solo
// con teclado no puede abrir el detalle de su trabajo.
document.addEventListener("keydown", (e) => {
  if (e.key !== "Enter" && e.key !== " ") return;
  const t = e.target;
  if (/^(INPUT|TEXTAREA|SELECT|BUTTON|A)$/.test(t.tagName)) return;
  const node = t.closest("[data-bnode]");
  if (node) { e.preventDefault(); openBrainCard(node.dataset.bnode); return; }
  const act = t.closest("[data-task-open]");
  if (act) { e.preventDefault(); act.click(); }
});
document.addEventListener("keydown", (e) => {
  if (e.key === "Escape") {
    if (R.approvalArmed) { desarmarAprobacion(); repaintApprovals(); }
    const cerrabaSettings = $("#settings").classList.contains("on");
    $("#settings").classList.remove("on");
    if (cerrabaSettings) settingsClosed();
    ["#newtask", "#alertbox", "#goaldetail", "#advances", "#newdm", "#newgoal", "#taskdetail", "#focusmodal", "#newperiod", "#install-modal", "#journal-modal"].forEach((sel) => { const el = $(sel); if (el) el.classList.remove("on"); });
    if ($("#attach-view").classList.contains("on")) {
      $("#attach-view").classList.remove("on");
      $("#attach-body").textContent = "";
    }
    if ($("#blockwhy").classList.contains("on")) answerBlockReason(false);
    closeBrainCard();
  }
  if (e.key === "/" && S.view === "brain" && !/^(INPUT|TEXTAREA)$/.test(e.target.tagName)) {
    const bq = $("#brain-q");
    if (bq) { e.preventDefault(); bq.focus(); }
  }
});

}
