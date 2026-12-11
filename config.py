"""
Модуль управления конфигурацией и локальными проверками приватности.

Отвечает за:
- Хранение структуры настроек приложения и значений по умолчанию;
- Автоматическое чтение и запись файла config.json;
- Нормализацию Base URL для совместимости с OpenAI SDK;
- Локальную фильтрацию текста из буфера обмена (защита от случайного чтения паролей и токенов).
"""

from __future__ import annotations

import copy
import json
import os
import sys
from pathlib import Path
from typing import Any

# Ключи поддерживаемых эмоций персонажа
EMOTION_IDLE = "idle"
EMOTION_THINKING = "thinking"
EMOTION_HAPPY = "happy"
EMOTION_ANGRY = "angry"
EMOTION_DRAG = "drag"

# Эмоции, которые пользователь может переопределить собственными картинками в Хабе
CONFIGURABLE_EMOTIONS: tuple[tuple[str, str], ...] = (
    (EMOTION_IDLE, "Обычный (Idle)"),
    (EMOTION_THINKING, "Думает (Thinking)"),
    (EMOTION_HAPPY, "Радуется (Happy)"),
    (EMOTION_ANGRY, "Злится / Вредничает (Angry)"),
)

# Значения настроек по умолчанию
DEFAULT_CONFIG: dict[str, Any] = {
    "api": {
        # По умолчанию указан https://openai.com согласно ТЗ;
        # при обращении к API клиент автоматически приводит его к https://api.openai.com/v1
        "base_url": "https://openai.com",
        "api_key": "",
        "model": "gpt-4o-mini",
        "saved_models": [
            "gpt-4o-mini",
            "gpt-4o",
            "gpt-4.1-mini",
            "deepseek-chat",
        ],
        "context_limit": 16,
        # Стоимость 1M токенов в долларах США (0.0 — не считать / бесплатная локальная модель)
        "input_price_per_1m": 0.15,
        "output_price_per_1m": 0.60,
    },
    "character": {
        # Пути к пользовательским изображениям (PNG / GIF / SVG).
        # Если путь пустой — используется встроенный векторный смайлик.
        "images": {
            EMOTION_IDLE: "",
            EMOTION_THINKING: "",
            EMOTION_HAPPY: "",
            EMOTION_ANGRY: "",
        },
        "size": 160,
        # Последняя сохранённая позиция оверлея на рабочем столе (None — вычислить автоматически)
        "pos_x": None,
        "pos_y": None,
        # Удаление фона у пользовательских картинок:
        # mode — auto | none | manual,
        # key_color — цвет пипетки, tolerance — допуск цвета (5–100),
        # edge_band — область удаления от краёв (0–100 %).
        # auto: прозрачные PNG не трогаем, непрозрачные чистим заливкой от краёв.
        "background": {
            "mode": "auto",
            "key_color": "#FFFFFF",
            "tolerance": 24,
            "edge_band": 30,
        },
    },
    "persona": {
        "system_prompt": (
            "Ты — дружелюбный и остроумный настольный ИИ-помощник Glebus. "
            "Отвечай кратко, по делу и на русском языке, если пользователь не просит иной язык. "
            "Используй Markdown для структурирования и блоков кода."
        ),
        "grumpy_mode": False,
    },
    "privacy": {
        # Реакция на буфер обмена по умолчанию СТРОГО выключена
        "clipboard_enabled": False,
        # Флаг подтверждения предупреждения о безопасности при первом включении
        "clipboard_consent_acknowledged": False,
    },
}


def get_app_data_dir() -> Path:
    """
    Возвращает директорию хранения config.json.

    В обычном режиме запуска файл хранится рядом со скриптами проекта.
    В собранном .exe (PyInstaller) — рядом с исполняемым файлом,
    а если каталог защищён от записи (например, Program Files),
    выполняется переключение в %APPDATA%/GlebusAIAgent.
    """
    if getattr(sys, "frozen", False):
        base_dir = Path(sys.executable).resolve().parent
    else:
        base_dir = Path(__file__).resolve().parent

    # Проверяем возможность записи в базовую папку
    if os.access(base_dir, os.W_OK):
        return base_dir

    fallback_dir = Path(os.environ.get("APPDATA", Path.home())) / "GlebusAIAgent"
    fallback_dir.mkdir(parents=True, exist_ok=True)
    return fallback_dir


def normalize_base_url(raw_url: str) -> str:
    """
    Приводит введённый пользователем Base URL к корректному виду для OpenAI SDK.

    Если пользователь оставил значение по умолчанию «https://openai.com»
    или указал «https://api.openai.com», автоматически используется
    официальный эндпоинт «https://api.openai.com/v1».
    Пользовательские прокси и локальные серверы (Ollama, LM Studio, OpenRouter)
    остаются без изменений (удаляются лишь лишние пробелы и завершающий слэш).
    """
    cleaned = (raw_url or "").strip().rstrip("/")
    if not cleaned:
        return "https://api.openai.com/v1"

    lowered = cleaned.lower()
    if lowered in {
        "https://openai.com",
        "http://openai.com",
        "https://www.openai.com",
        "https://api.openai.com",
        "http://api.openai.com",
    }:
        return "https://api.openai.com/v1"

    return cleaned


def is_safe_clipboard_text(text: str) -> bool:
    """
    Локальная проверка безопасности текста из буфера обмена.

    Правила фильтрации:
    1. Текст должен быть длиннее 15 символов (после обрезки крайних пробелов).
    2. Защита от случайного чтения паролей, токенов и API-ключей:
       если строка длиннее 20 символов и НЕ содержит ни одного пробельного символа,
       она считается потенциальным секретом и игнорируется.

    Возвращает True только если можно показать пользователю значок лампочки.
    Никакие данные на этом этапе по сети не отправляются.
    """
    if not text or not isinstance(text, str):
        return False

    stripped = text.strip()
    if len(stripped) <= 15:
        return False

    # Локальная защита от паролей, токенов, хешей и ключей:
    # строка > 20 символов без пробелов не должна вызывать реакцию
    has_whitespace = any(ch.isspace() for ch in stripped)
    if len(stripped) > 20 and not has_whitespace:
        return False

    return True


def _deep_merge(defaults: dict[str, Any], loaded: dict[str, Any]) -> dict[str, Any]:
    """Рекурсивно объединяет загруженный словарь с дефолтными значениями."""
    result = copy.deepcopy(defaults)
    for key, value in loaded.items():
        if (
            key in result
            and isinstance(result[key], dict)
            and isinstance(value, dict)
        ):
            result[key] = _deep_merge(result[key], value)
        else:
            result[key] = value
    return result


class ConfigManager:
    """Менеджер чтения, изменения и автосохранения настроек в config.json."""

    def __init__(self, config_path: Path | None = None) -> None:
        self.path: Path = config_path or (get_app_data_dir() / "config.json")
        self.data: dict[str, Any] = copy.deepcopy(DEFAULT_CONFIG)
        self.load()

    def load(self) -> dict[str, Any]:
        """Загружает настройки из config.json; при отсутствии файла создаёт новый."""
        if not self.path.exists():
            self.data = copy.deepcopy(DEFAULT_CONFIG)
            self.save()
            return self.data

        try:
            with self.path.open("r", encoding="utf-8") as f:
                loaded = json.load(f)
            if isinstance(loaded, dict):
                self.data = _deep_merge(DEFAULT_CONFIG, loaded)
            else:
                self.data = copy.deepcopy(DEFAULT_CONFIG)
        except (OSError, json.JSONDecodeError):
            # Если файл повреждён, восстанавливаем безопасные настройки по умолчанию
            self.data = copy.deepcopy(DEFAULT_CONFIG)

        # Гарантируем, что выбранная модель присутствует в списке saved_models
        api_cfg = self.data["api"]
        current_model = str(api_cfg.get("model", "")).strip()
        saved_models = [
            str(m).strip()
            for m in api_cfg.get("saved_models", [])
            if str(m).strip()
        ]
        if current_model and current_model not in saved_models:
            saved_models.insert(0, current_model)
        if not saved_models:
            saved_models = list(DEFAULT_CONFIG["api"]["saved_models"])
        api_cfg["saved_models"] = saved_models
        if not current_model:
            api_cfg["model"] = saved_models[0]

        # Миграция старого режима удаления фона "flood" на новый "auto"
        background_cfg = self.data["character"].get("background")
        if isinstance(background_cfg, dict) and str(
            background_cfg.get("mode", "")
        ).strip().lower() == "flood":
            background_cfg["mode"] = "auto"

        return self.data

    def save(self) -> bool:
        """Атомарно сохраняет текущие настройки в config.json."""
        try:
            self.path.parent.mkdir(parents=True, exist_ok=True)
            temp_path = self.path.with_suffix(".json.tmp")
            with temp_path.open("w", encoding="utf-8") as f:
                json.dump(self.data, f, ensure_ascii=False, indent=2)
            temp_path.replace(self.path)
            return True
        except OSError:
            return False

    # --- Удобные свойства-аксессоры ---

    @property
    def api(self) -> dict[str, Any]:
        return self.data["api"]

    @property
    def character(self) -> dict[str, Any]:
        return self.data["character"]

    @property
    def persona(self) -> dict[str, Any]:
        return self.data["persona"]

    @property
    def privacy(self) -> dict[str, Any]:
        return self.data["privacy"]

    @property
    def background(self) -> dict[str, Any]:
        """Настройки удаления фона у картинок персонажа."""
        background = self.character.get("background")
        if not isinstance(background, dict):
            background = {}
            self.character["background"] = background
        return background

    def set_background(self, values: dict[str, Any]) -> None:
        """Сохраняет настройки удаления фона в config.json."""
        background = self.background
        background.clear()
        background.update(values)
        self.save()

    def get_emotion_image(self, emotion: str) -> str:
        """Возвращает путь к пользовательскому изображению эмоции или пустую строку."""
        images = self.character.get("images", {})
        path_str = str(images.get(emotion, "") or "").strip()
        if path_str and Path(path_str).is_file():
            return path_str
        return ""

    def set_emotion_image(self, emotion: str, file_path: str) -> None:
        """Устанавливает путь к изображению эмоции и сохраняет конфиг."""
        self.character.setdefault("images", {})[emotion] = file_path.strip()
        self.save()

    def add_model(self, model_id: str) -> list[str]:
        """Добавляет модель в выпадающий список, делает её активной и сохраняет."""
        cleaned = model_id.strip()
        if not cleaned:
            return self.api["saved_models"]

        models: list[str] = self.api.setdefault("saved_models", [])
        if cleaned not in models:
            models.append(cleaned)
        self.api["model"] = cleaned
        self.save()
        return models

    def remove_model(self, model_id: str) -> list[str]:
        """Удаляет модель из списка (оставляя минимум одну) и сохраняет."""
        models: list[str] = self.api.setdefault("saved_models", [])
        if model_id in models and len(models) > 1:
            models.remove(model_id)
            if self.api.get("model") == model_id:
                self.api["model"] = models[0]
            self.save()
        return models

    def calculate_cost(self, input_tokens: int, output_tokens: int) -> float:
        """Вычисляет стоимость в долларах США по заданным ценам за 1M токенов."""
        in_price = float(self.api.get("input_price_per_1m", 0.0) or 0.0)
        out_price = float(self.api.get("output_price_per_1m", 0.0) or 0.0)
        return (input_tokens / 1_000_000.0) * in_price + (
            output_tokens / 1_000_000.0
        ) * out_price
