async function model(origin, name, digest) {
  const response = await fetch(origin + "/voice-model/" + name, { redirect: "error" });
  if (!response.ok) throw Error();
  const bytes = await response.arrayBuffer();
  const hash = new Uint8Array(await crypto.subtle.digest("SHA-256", bytes));
  if (Array.from(hash, b => b.toString(16).padStart(2, "0")).join("") !== digest) throw Error();
  return new Uint8Array(bytes);
}

export function modelFiles(origin = "") {
  return Promise.all([
    model(origin, "model.gguf", "9e2bb7e470cbba485165b148b0b9f5c8b23e9f911607e44bde84cd462ee4f79b"),
    model(origin, "tokenizer.json", "cd63159699cdf6eba9125ebbd5f9d88b97db6925f9fe4bdf71d6a662272e751e"),
  ]);
}
