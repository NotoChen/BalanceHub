const FAVORITE_MODELS_STORAGE_KEY = "balancehub.favoriteModels.v1";

export function loadFavoriteModels(): Set<string> {
  if (typeof localStorage === "undefined") return new Set();
  try {
    const raw = localStorage.getItem(FAVORITE_MODELS_STORAGE_KEY);
    if (!raw) return new Set();
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed)) return new Set();
    return new Set(
      parsed
        .filter((item): item is string => typeof item === "string" && item.trim().length > 0)
        .map((item) => item.trim()),
    );
  } catch {
    return new Set();
  }
}

export function saveFavoriteModels(favorites: ReadonlySet<string>): void {
  if (typeof localStorage === "undefined") return;
  try {
    localStorage.setItem(FAVORITE_MODELS_STORAGE_KEY, JSON.stringify([...favorites]));
  } catch {
    // 忽略受限存储环境下的持久化错误
  }
}

export function toggleFavoriteModel(
  current: ReadonlySet<string>,
  modelName: string,
): Set<string> {
  const next = new Set(current);
  const trimmed = modelName.trim();
  if (!trimmed) return next;
  if (next.has(trimmed)) next.delete(trimmed);
  else next.add(trimmed);
  return next;
}
