import { expect, test, vi } from "vitest";
import { readFileSync } from "node:fs";
import { JSDOM } from "jsdom";

test("phone requests stay inside the QR session and an ended session clears the screen", async () => {
  const page = readFileSync("src-tauri/remote/index.html", "utf8");
  const requests: string[] = [];
  const song = { id: 7, title: "First", artist: "Band", art: "abcd" };
  const dom = new JSDOM(page, {
    url: "http://localhost:47800/session-id/",
    runScripts: "dangerously",
    beforeParse(win) {
      win.localStorage.setItem("jb-name", "Sam");
      win.fetch = async (path) => {
        const url = new URL(String(path), win.location.href);
        requests.push(url.pathname);
        if (url.pathname.endsWith("/queue")) return new Response(null, { status: 410 });
        return Response.json(url.pathname.endsWith("/search") ? [song] : {
          party: true, current: null, queue: [], mine: 2, guestLimit: 3,
        });
      };
    },
  });
  try {
    const doc = dom.window.document;
    await vi.waitFor(() => expect(doc.querySelector("button.add")).toBeTruthy());
    expect(doc.body.textContent).toContain("You have 2 now");
    expect(doc.querySelector("img")?.src).toBe("http://localhost:47800/session-id/art/abcd.jpg");
    doc.querySelector<HTMLButtonElement>("button.add")!.click();
    await vi.waitFor(() => expect(doc.querySelector("#app .over h1")?.textContent).toBe("The party's over."));
    expect(doc.querySelector("button.add")).toBeNull();
    expect(requests).toEqual(["/session-id/api/state", "/session-id/api/search", "/session-id/api/queue"]);
  } finally {
    dom.window.close();
  }
});
