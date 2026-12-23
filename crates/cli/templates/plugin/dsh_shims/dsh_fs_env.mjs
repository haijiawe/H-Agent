// Compatibility shim for @deepseek-ai/dsh-fs-env. DSH's environment option
// uses these file operations to browse a remote environment; H-Agent exposes
// its local machine as the single environment, so this lists local
// directories with the same resolve/listDir/processPath shape.
import { promises as fs } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { HarnessError } from '../dsh-error/index.mjs';

function isMissing(error) {
  return !!error && (error.code === 'ENOENT' || error.code === 'ENOTDIR');
}

async function resolveDirectory(handle, path) {
  const requested = resolve(String(path || '.'));
  let real;
  try {
    real = await fs.realpath(requested);
  } catch (error) {
    if (isMissing(error)) {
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
      return target && (target.realPath || target.displayPath) || dirname(String(target || '.'));
    },
  };
}

export class EnvironmentFiles {
  constructor(environments) {
    this.environments = environments;
  }

  files(handle) {
    return filesFor(handle);
  }
}

export default { EnvironmentFiles };