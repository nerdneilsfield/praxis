import type { SessionUploadWriteResult } from "../rpc/types.generated";
import type { RelayRpc } from "./rpc";

export interface Attachment {
  file: File;
  uploadId: string;
}

function encode(chunk: Blob): Promise<string> {
  if (!chunk.size) return Promise.resolve("");
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onerror = () => reject(reader.error);
    reader.onload = () => resolve(String(reader.result).split(",")[1]);
    reader.readAsDataURL(chunk);
  });
}

// Upload only on submit. On an explicit retry, the host's offset includes chunks
// it accepted even if the reply was lost on the previous connection.
export async function upload(
  rpc: RelayRpc,
  session_id: string,
  attachment: Attachment,
  progress: (size: number) => void,
) {
  const { file, uploadId } = attachment;
  if (file.size > 512 * 1024 * 1024) throw new Error("文件不能超过 512 MiB");
  const params = { session_id, upload_id: uploadId, name: file.name };
  const status = await rpc.call("session/uploadStatus", params);
  let offset = status.size;
  let result: SessionUploadWriteResult = status;
  if (!status.exists || offset < file.size) {
    do {
      const data = await encode(file.slice(offset, offset + 256 * 1024));
      result = await rpc.call("session/uploadWrite", { ...params, offset, data });
      offset = result.size;
      progress(offset);
    } while (offset < file.size);
  }
  return `[已上传附件]\n- ${result.name} (${result.size} B): ${result.path}`;
}
