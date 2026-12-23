// Compatibility shim for @deepseek-ai/dsh-fs-exec-host. The execution-host
// option browses one host's directories; H-Agent offers only its local machine,
// so directory listing is served from the local filesystem.
import { promises as fs } from 'node:fs';
import { join, resolve } from 'node:path';
import { HarnessError } from '../dsh-error/index.mjs';

async function resolveDirectory(handle, path) {
  const requested = resolve(String(path || '.'));
  let real;
  try {
    real = await fs.realpath(requested);
  } catch (error) {
    if (error && (error.code === 'ENOENT' || error.code === 'ENOTDIR')) {
      throw new HarnessError(`directory ${requested} was not found`, 'FS_NOT_FOUND', { cause: error });
    }
    throw error;
  }
  const stat = await fs.stat(real);
  if (!stat.isDirectory()) {
    throw new HarnessError(`${requested} is not a directory`, 'FS_NOT_DIRECTORY');
  }
  return { handle, displayPath: real, realPath: real, targetKey: `${handle}\u0000${real}` };
}

function filesFor(handle) {
  return {
    async resolve(path) {
      return resolveDirectory(handle, path);
    },
    async listDir(target) {
      const directory = target && (target.realPath || target.displayPath);
      if (!directory) throw new HarnessError('no directory target', 'FS_NOT_FOUND');
      const entries = await fs.readdir(directory, { withFileTypes: true });
      entries.sort((left, right) => left.name.localeCompare(right.name));
      return entries.map((entry) => {
        const path = join(directory, entry.name);
        const type = entry.isDirectory() ? 'directory' : entry.isFile() ? 'file' : entry.isSymbolicLink() ? 'symlink' : 'other';
        return {
          name: entry.name,
          type,
          target: { handle, displayPath: path, realPath: path, targetKey: `${handle}\u0000${path}` },
        };
      });
    },
    processPath(target) {
      return target && (target.realPath || target.displayPath) || '';
    },
  };
}

export class ExecHostFiles {
  constructor(execHosts) {
    this.execHosts = execHosts;
  }

  files(handle) {
    return filesFor(handle);
  }
}

export default { ExecHostFiles };