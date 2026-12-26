export type ArchiveInfo = { original: number; archive: number; mime: string } & (
  | { kind: 'file' | 'audio' | 'video' }
  | { kind: 'stereo'; width: number; height: number; fps: number; frames: number }
);

export interface ConversionOptions {
  destination?: FileSystemFileHandle;
  onProgress?: (progress: { done: number; total: number; finishing?: boolean }) => void;
}

export interface PackOptions extends ConversionOptions {
  video?: {
    width: number;
    height: number;
    fps: number;
    temporal?: boolean;
    cross?: boolean;
    fullSearch?: boolean;
  };
}

export class MiddleOut {
  readonly bytesRead: number;
  readonly memoryBytes: number;
  pack(source: File, options?: PackOptions): Promise<File>;
  restore(archive: File, options?: ConversionOptions): Promise<File>;
  inspect(archive: File): Promise<ArchiveInfo>;
  read(archive: File, offset: number, length: number): Promise<Uint8Array>;
  frame(archive: File, index: number): Promise<Uint8Array>;
  mediaURL(archive: File, info?: ArchiveInfo): Promise<string>;
  close(): void;
}

export function mediaReady(): Promise<ServiceWorkerRegistration>;
