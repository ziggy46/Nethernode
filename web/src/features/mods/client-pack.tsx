import { useMutation } from "@tanstack/react-query";
import { CircleCheck, Download, Package } from "lucide-react";
import { useState } from "react";

import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import type { Server } from "@/gen/nethernode/v1/servers_pb";
import { errorMessage } from "@/lib/api";

import { loaderName } from "../servers/format";

interface Summary {
  linked: number;
  bundled: number;
  server_only: number;
}

type Format = "mrpack" | "zip";

async function downloadPack(server: Server, format: Format): Promise<Summary> {
  const response = await fetch(`/api/servers/${server.id}/mods/pack?format=${format}`);
  if (!response.ok) {
    const body = (await response.json().catch(() => null)) as { message?: string } | null;
    throw new Error(body?.message || "Couldn't make the modpack.");
  }
  const url = URL.createObjectURL(await response.blob());
  const link = document.createElement("a");
  link.href = url;
  link.download = `${server.slug}-mods.${format}`;
  link.click();
  // Revoking right away can cancel the download in some browsers.
  setTimeout(() => URL.revokeObjectURL(url), 60_000);
  return JSON.parse(response.headers.get("x-modpack-summary") ?? "{}") as Summary;
}

const mods = (n: number) => `${n} mod${n === 1 ? "" : "s"}`;

/** A button that packs the server's mods into one file for players. */
export function ClientPack({ server, disabled }: { server: Server; disabled: boolean }) {
  const [open, setOpen] = useState(false);
  const make = useMutation({ mutationFn: (format: Format) => downloadPack(server, format) });
  const done = make.data;
  return (
    <>
      <Button
        size="mini"
        disabled={disabled}
        onClick={() => {
          make.reset();
          setOpen(true);
        }}
      >
        <Package />
        Player modpack
      </Button>
      <Dialog open={open} onOpenChange={setOpen}>
        <DialogContent className="w-[480px]">
          <DialogHeader>
            <DialogTitle>Player modpack</DialogTitle>
            <DialogDescription>
              This server's mods in one file to send your players. Download it again after you change mods.
            </DialogDescription>
          </DialogHeader>
          <ul className="mb-3 flex flex-col gap-2 text-label text-text-secondary">
            <li>
              <span className="font-medium text-text-primary">.mrpack</span>: players import it in the
              Modrinth App or Prism Launcher, which sets up Minecraft, the mod loader, and the mods.
            </li>
            <li>
              <span className="font-medium text-text-primary">.zip</span>: just the mod files. Players install
              Minecraft {server.mcVersion} with {loaderName(server.loader)} themselves, then unzip into their
              mods folder.
            </li>
          </ul>
          <div aria-live="polite">
            {make.isError && <p className="mb-3 text-danger text-label">{errorMessage(make.error)}</p>}
            {done && (
              <div className="mb-3 text-label text-text-secondary">
                <p className="flex items-center gap-1.5">
                  <CircleCheck className="size-4 shrink-0 text-success" aria-hidden />
                  Downloaded with {mods(done.linked + done.bundled)}.
                </p>
                {make.variables === "mrpack" && done.bundled > 0 && (
                  <p className="mt-1 text-meta text-text-muted">
                    {mods(done.bundled)} not found on Modrinth {done.bundled === 1 ? "is" : "are"} packed
                    inside the file.
                  </p>
                )}
                {done.server_only > 0 && (
                  <p className="mt-1 text-meta text-text-muted">
                    {mods(done.server_only)} left out because only the server needs{" "}
                    {done.server_only === 1 ? "it" : "them"}.
                  </p>
                )}
              </div>
            )}
          </div>
          <div className="flex justify-end gap-2">
            <Button size="mini" disabled={make.isPending} onClick={() => make.mutate("zip")}>
              <Download />
              .zip
            </Button>
            <Button
              size="mini"
              variant="primary"
              disabled={make.isPending}
              onClick={() => make.mutate("mrpack")}
            >
              <Download />
              .mrpack
            </Button>
          </div>
          {make.isPending && <p className="mt-2 text-right text-meta text-text-muted">Packing…</p>}
        </DialogContent>
      </Dialog>
    </>
  );
}
