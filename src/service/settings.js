"use strict";
// The settings page. Texts from the speakers are only ever set as text, never as HTML.
const $ = (id) => document.getElementById(id);
let version = null;
let saved = "";

function say(text, bad = false) {
  $("message").textContent = text;
  $("message").className = bad ? "bad" : "";
}

function element(tag, properties = {}, ...children) {
  const e = Object.assign(document.createElement(tag), properties);
  e.append(...children);
  return e;
}

function field(text, key, input) {
  input.dataset.key = key;
  return element("label", {}, text, input);
}

function show(settings) {
  version = settings.version;
  document.querySelectorAll("#speakers > div").forEach((e) => e.remove());
  for (const [slug, s] of Object.entries(settings.speakers)) {
    const check = (checked) => element("input", { type: "checkbox", checked });
    const box = element("div", {}, element("div", { className: "zone" }, s.zone, element("span", { textContent: s.model })));
    box.dataset.slug = slug;
    if (s.native) {
      box.append(element("p", { textContent: "Has AirPlay itself, so it needs no room here." }));
    } else {
      const name = element("input", { type: "text", value: s.airplay_name, placeholder: s.usual_name, maxLength: 50 });
      const loudest = element("input", { type: "number", min: 1, max: 100, value: s.volume_max ?? "", placeholder: "as all rooms" });
      box.append(field("In the AirPlay list", "shown", check(s.shown)), field("Name in AirPlay", "airplay_name", name));
      box.append(field("Loudest volume in %", "volume_max", loudest));
    }
    box.append(field("May help other rooms to start", "helps", check(s.helps)));
    $("speakers").append(box);
  }
  if (!Object.keys(settings.speakers).length) {
    $("speakers").append(element("div", { textContent: "No speakers found yet. Load the page again in a minute." }));
  }
  $("volume").value = settings.volume_max;
  $("follow").checked = settings.follow_speaker;
  saved = JSON.stringify(collect());
  changed();
}

function collect() {
  const speakers = {};
  for (const box of document.querySelectorAll("#speakers > div[data-slug]")) {
    speakers[box.dataset.slug] = {};
    for (const input of box.querySelectorAll("input")) {
      const text = input.value.trim();
      const value = { checkbox: input.checked, number: text === "" ? null : Number(text) }[input.type];
      speakers[box.dataset.slug][input.dataset.key] = value === undefined ? text : value;
    }
  }
  return { version, volume_max: Number($("volume").value), follow_speaker: $("follow").checked, speakers };
}

function changed() {
  $("percent").textContent = `${$("volume").value} %`;
  const now = collect();
  const isNew = JSON.stringify(now) !== saved;
  $("save").disabled = !isNew;
  const helpers = Object.values(now.speakers).filter((s) => s.helps).length;
  if (helpers < 2 && Object.keys(now.speakers).length > 1) {
    say("With fewer than two speakers that may help, a room may not start.", true);
  } else {
    say(isNew ? "Not saved yet" : "");
  }
}

async function ask(options) {
  const answer = await fetch("/settings.json", options);
  if (!answer.ok) throw new Error((await answer.text()).trim());
  return answer.json();
}

$("form").addEventListener("input", changed);
$("form").addEventListener("submit", async (event) => {
  event.preventDefault();
  $("save").disabled = true;
  say("Saving ...");
  try {
    show(await ask({ method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(collect()) }));
    say("Saved. It takes effect within half a minute; a room that plays is changed when its music ends.");
  } catch (e) {
    $("save").disabled = false;
    say(e.message, true);
  }
});
$("report").addEventListener("click", async () => {
  $("report").disabled = true;
  $("reported").textContent = "Asking the speakers, this takes some seconds ...";
  try {
    const answer = await fetch("/settings/report");
    const text = (await answer.text()).trim();
    if (!answer.ok) throw new Error(text);
    $("text").value = text;
    $("text").hidden = $("copy").hidden = false;
    $("reported").textContent = "";
  } catch (e) {
    $("reported").textContent = e.message;
  }
  $("report").disabled = false;
});
$("copy").addEventListener("click", () => {
  $("text").select();
  // navigator.clipboard is only there with https
  $("reported").textContent = document.execCommand("copy") ? "Copied" : "Select the text and copy it by hand.";
});
ask().then(show).catch((e) => say(e.message, true));
