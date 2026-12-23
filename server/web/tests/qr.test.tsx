/**
 * A link as a QR code (src/library/QrDialog.tsx), for a file, a shared folder and a short link.
 * Not upstream, where the way of a link onto a phone was to type it.
 */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, screen } from "@testing-library/react";
import { makeQr, qrToSvg } from "@/components/profile/qr";
import { openPanel, page, pause } from "./panel";

const copied: string[] = [];
beforeEach(() => {
  copied.length = 0;
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { writeText: async (text: string) => void copied.push(text) },
  });
});
afterEach(cleanup);

/**
 * The codes macOS makes of two addresses (CIQRCodeGenerator, level M), a row of squares as a
 * number. Upstream's generator put the format information the wrong way round and left out the
 * version, and no camera read what it made: neither the code of a link, nor the one that
 * switches on two-factor sign-in. All lengths up to 213 were read back with Vision that day.
 */
const PLAKAT = "https://files.example.com/s/alicja/plakat";
const LONG =
  "https://files.example.com/a/alicja/wakacje-nad-morzem-z-cala-rodzina-i-psem-ktory-nie-lubi-wody-ale-lubi-pilke-i-kanapki";
const BY_THE_SYSTEM = {
  [PLAKAT]:
    "1fce977f 10486c41 1757235d 1752fa5d 175d1e5d 10543941 1fd5557f 105100 17c4c87c 183f8f71 c61b0b0 7617a " +
    "57ee8c 3301ff1 acd285c 52440e2 174c90c 1a8b53f5 13e37d34 17920102 14542ff7 189d1f 1fcefb5c 105ba310 " +
    "175b49f7 1753960f 175b647e 104a71ca 1fd6cab4",
  [LONG]:
    "1fce22c0d97f 104270f73a41 17502fa55a5d 175815e8e35d 175f03f3c75d 1058f9160041 1fd55555557f 1a531f9200 " +
    "17cdcbf0cc7c 639874ae117 1c5dc4363fea 795cc0718bc 4d72ee4e4c1 d3aa188d389 1b4805153f6a 100d5e3dd5ff " +
    "13cb8578c043 71a206bf38d 135c39368676 98d4ebdf2dd 1ffbeff861f8 151e2919631d 1f5085553f56 15114d191d1e " +
    "11fdc5f8a3f9 1d9d0ee0e001 14e9b145af92 172bc83b9e5c 8c00c2a6c51 110a5bd8e04d 5a21443f26 7b9debd3a6f " +
    "1fec1234683a 1227c759e383 14db985278e f3489b79b56 134e2dfccdf3 197d18e31d 1fc02f551f56 105e231fd71c " +
    "175b09f46bfb 175fd738f037 175d14c60d8e 104c094f1334 1fdd1e588372",
};

it("can be read, short or long", () => {
  for (const [text, rows] of Object.entries(BY_THE_SYSTEM)) {
    const { modules } = makeQr(text);
    const asNumbers = modules.map((row) => BigInt(`0b${row.map(Number).join("")}`).toString(16));
    expect(asNumbers.join(" ")).toBe(rows);
  }
});

/** The window with the code of this address, and nothing else in the code. */
async function shows(url: string) {
  const code = await screen.findByRole("img", { name: `QR code of ${url}` });
  const drawn = document.createElement("div");
  drawn.innerHTML = qrToSvg(makeQr(url));
  expect(code.querySelector("path")!.getAttribute("d")).toBe(drawn.querySelector("path")!.getAttribute("d"));
  fireEvent.click(screen.getByRole("button", { name: "Copy link" }));
  await pause();
  expect(copied).toEqual([url]);
}

it("of a file, from its menu", async () => {
  let row = { code: "", ext: "" };
  let tag = "";
  await openPanel("/dashboard?all=1", () =>
    page("dashboard", (props) => {
      row = props.items.find((i: { filename: string }) => i.filename === "screenshot-1.png");
      tag = props.userCode;
    }),
  );
  fireEvent.contextMenu(screen.getByRole("option", { name: "screenshot-1.png" }));
  const entry = await screen.findByRole("menuitem", { name: "QR code" });
  await act(async () => void fireEvent.click(entry));
  await pause();
  expect(screen.getByRole("dialog", { name: "screenshot-1.png" })).toBeTruthy();
  await shows(`https://files.example.com/${tag}/${row.code}.${row.ext}`);
});

it("of a short link", async () => {
  const url = PLAKAT;
  await openPanel("/dashboard/links", () =>
    page("dashboard-links", (props) => {
      props.links = [{ ...props.links[0], code: "alicja/plakat", url }];
    }),
  );
  fireEvent.click(screen.getByRole("button", { name: "QR code" }));
  await pause();
  expect(screen.getByRole("dialog", { name: "files.example.com/s/alicja/plakat" })).toBeTruthy();
  await shows(url);
});

it("says when an address is too long for one", async () => {
  await openPanel("/dashboard/links", () =>
    page("dashboard-links", (props) => {
      props.links = [{ ...props.links[0], url: `https://files.example.com/s/alicja/${"x".repeat(200)}` }];
    }),
  );
  fireEvent.click(screen.getByRole("button", { name: "QR code" }));
  await pause();
  expect(screen.getByRole("alert").textContent).toBe("This address is too long for a QR code.");
  expect(screen.getByRole<HTMLButtonElement>("button", { name: "Save as PNG" }).disabled).toBe(true);
});

it("is saved as a picture with whole squares", async () => {
  const filled: number[][] = [];
  const ink = { fillStyle: "", fillRect: (...at: number[]) => void filled.push(at) };
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(ink as unknown as null);
  const sizes: number[] = [];
  vi.spyOn(HTMLCanvasElement.prototype, "toBlob").mockImplementation(function (this: HTMLCanvasElement, done) {
    sizes.push(this.width, this.height);
    done(new Blob(["x"], { type: "image/png" }));
  });
  URL.createObjectURL = () => "blob:code";
  URL.revokeObjectURL = () => {};
  const saved: string[] = [];
  vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (this: HTMLAnchorElement) {
    saved.push(this.download);
  });
  const url = PLAKAT;
  await openPanel("/dashboard/links", () =>
    page("dashboard-links", (props) => {
      props.links = [{ ...props.links[0], code: "alicja/plakat", url }];
    }),
  );
  fireEvent.click(screen.getByRole("button", { name: "QR code" }));
  await pause();
  fireEvent.click(screen.getByRole("button", { name: "Save as PNG" }));
  // A slash is no letter of a file's name.
  expect(saved).toEqual(["files.example.com s alicja plakat - QR.png"]);
  const { size, modules } = makeQr(url);
  const square = sizes[0] / (size + 8);
  expect(sizes[0]).toBe(sizes[1]);
  expect(sizes[0]).toBeGreaterThan(900);
  expect(Number.isInteger(square)).toBe(true);
  // The white ground first, and then a square for each dark one, with the empty edge around.
  expect(filled[0]).toEqual([0, 0, sizes[0], sizes[0]]);
  expect(filled).toHaveLength(1 + modules.flat().filter(Boolean).length);
  expect(filled[1]).toEqual([4 * square, 4 * square, square, square]);
  vi.restoreAllMocks();
});
