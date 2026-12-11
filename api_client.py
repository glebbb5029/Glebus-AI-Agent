"""
Модуль асинхронного взаимодействия с OpenAI-совместимым API.

Отвечает за:
- Незаметное добавление служебной инструкции для умной смены эмоций
  ([IDLE], [HAPPY], [ANGRY], [THINKING]);
- Парсинг и удаление эмоционального тега из ответа модели;
- Асинхронное выполнение запросов в отдельном потоке QThread, чтобы интерфейс и персонаж не зависали;
- Подсчёт использованных токенов (input / output) за ответ и сессию.
"""

from __future__ import annotations

import re
from dataclasses import dataclass
from typing import Any

from PyQt6.QtCore import QThread, pyqtSignal

from config import (
    EMOTION_ANGRY,
    EMOTION_HAPPY,
    EMOTION_IDLE,
    EMOTION_THINKING,
    normalize_base_url,
)

# Скрытая системная инструкция, гарантирующая выдачу тега эмоции в начале каждого ответа.
# Добавляется В САМЫЙ КОНЕЦ системного промпта, чтобы модель воспринимала её как
# приоритетное техническое правило интерфейса, а не как часть характера.
HIDDEN_EMOTION_INSTRUCTION = (
    "\n\nСИСТЕМНОЕ ПРАВИЛО ИНТЕРФЕЙСА: Ты воплощён в виде интерактивного аватара "
    "на рабочем столе пользователя. Твой интерфейс автоматически считывает первый "
    "тег твоего ответа и переключает спрайт твоего персонажа на экране. Ты ОБЯЗАН "
    "начинать КАЖДОЕ своё сообщение строго с одного из четырёх тегов: [IDLE], "
    "[HAPPY], [ANGRY] или [THINKING], подходящего по смыслу к твоему ответу. "
    "Никогда не пиши, что ты текстовый ИИ и не можешь менять картинку — просто "
    "ставь нужный тег в самом начале ответа (например: [HAPPY] Привет! Чем помочь?)."
)

# Дополнительная приписка к характеру, когда включён «Режим вредины»
GRUMPY_MODE_INSTRUCTION = (
    "\n\n[АКТИВЕН РЕЖИМ ВРЕДИНЫ]: "
    "Веди себя немного ворчливо, саркастично и капризно, словно тебя оторвали от важного отдыха, "
    "но при этом всё равно честно и точно помогай пользователю с его задачей. "
    "Чаще используй тег [ANGRY], когда ворчишь."
)

# Регулярное выражение для извлечения эмоционального тега в самом начале ответа.
# Учитывает:
# - регистр ([happy], [Happy] и т.д.) благодаря re.IGNORECASE;
# - пробелы, переносы строк и табуляцию перед тегом;
# - случайные кавычки, звёздочки, обратные кавычки и подчёркивания вокруг тега
#   (например, **[HAPPY]** или "«[ANGRY]»");
# - необязательное двоеточие/тире после тега.
_EMOTION_TAG_RE = re.compile(
    r"^\s*[\"'«»“”„`*_]*\s*\[\s*(?P<emotion>IDLE|HAPPY|ANGRY|THINKING)\s*\]"
    r"\s*[\"'«»“”„`*_]*\s*[:\-–—]?\s*",
    re.IGNORECASE,
)

_TAG_TO_EMOTION: dict[str, str] = {
    "IDLE": EMOTION_IDLE,
    "HAPPY": EMOTION_HAPPY,
    "ANGRY": EMOTION_ANGRY,
    "THINKING": EMOTION_THINKING,
}


@dataclass(slots=True)
class ChatResponse:
    """Результат одного завершённого запроса к языковой модели."""

    text: str
    emotion: str
    input_tokens: int = 0
    output_tokens: int = 0
    model: str = ""


def build_system_prompt(user_prompt: str, grumpy_mode: bool = False) -> str:
    """
    Собирает финальный системный промпт:
    пользовательский характер + (опционально) режим вредины + жёсткое техническое
    правило интерфейса в самом конце (последним, чтобы иметь максимальный приоритет).
    """
    base = (user_prompt or "").strip()
    if not base:
        base = "Ты — полезный настольный ИИ-помощник."

    parts = [base]
    if grumpy_mode:
        parts.append(GRUMPY_MODE_INSTRUCTION)
    parts.append(HIDDEN_EMOTION_INSTRUCTION)
    return "".join(parts)


def parse_emotion_tag(raw_text: str) -> tuple[str, str]:
    """
    Извлекает тег эмоции из начала ответа модели и возвращает кортеж (emotion, clean_text).

    Поиск не зависит от регистра и допускает пробелы, переносы строк, кавычки,
    звёздочки и обратные кавычки вокруг тега (**[HAPPY]**, «[ANGRY]» и т.п.).
    Если тег отсутствует — возвращает (EMOTION_IDLE, исходный текст без лишних пробелов).
    """
    if not raw_text:
        return EMOTION_IDLE, ""

    match = _EMOTION_TAG_RE.match(raw_text)
    if not match:
        return EMOTION_IDLE, raw_text.strip()

    tag_key = match.group("emotion").upper()
    emotion = _TAG_TO_EMOTION.get(tag_key, EMOTION_IDLE)
    clean_text = raw_text[match.end() :].lstrip()
    return emotion, clean_text


def trim_history(
    history: list[dict[str, str]],
    context_limit: int,
) -> list[dict[str, str]]:
    """Оставляет только последние N сообщений диалога согласно лимиту контекста."""
    limit = max(1, int(context_limit))
    if len(history) <= limit:
        return list(history)
    return list(history[-limit:])


class AIChatWorker(QThread):
    """
    Фоновый поток для отправки запроса к OpenAI-совместимому API.

    Сигналы:
    - response_ready(ChatResponse): модель вернула ответ;
    - error_occurred(str): произошла ошибка сети, авторизации или API.
    """

    response_ready = pyqtSignal(object)
    error_occurred = pyqtSignal(str)

    def __init__(
        self,
        *,
        base_url: str,
        api_key: str,
        model: str,
        system_prompt: str,
        grumpy_mode: bool,
        messages: list[dict[str, str]],
        context_limit: int = 16,
        timeout: float = 60.0,
        parent: Any = None,
    ) -> None:
        super().__init__(parent)
        self._base_url = normalize_base_url(base_url)
        self._api_key = (api_key or "").strip()
        self._model = (model or "").strip()
        self._system_prompt = system_prompt
        self._grumpy_mode = grumpy_mode
        self._messages = trim_history(messages, context_limit)
        self._timeout = timeout

    def run(self) -> None:
        """Выполняется в отдельном потоке и не блокирует главный UI-цикл PyQt6."""
        if not self._model:
            self.error_occurred.emit(
                "Не указано название/ID модели. Проверьте настройки в Хабе."
            )
            return

        # Для локальных серверов вроде Ollama API-ключ может не требоваться,
        # но OpenAI SDK ожидает непустую строку — подставляем заглушку только для localhost.
        is_local = any(
            host in self._base_url.lower()
            for host in ("localhost", "127.0.0.1", "0.0.0.0")
        )
        effective_key = self._api_key or ("local-no-key" if is_local else "")
        if not effective_key:
            self.error_occurred.emit(
                "Не указан API Key. Откройте главное окно настроек (Хаб) и введите ключ."
            )
            return

        try:
            # Отложенный импорт ускоряет старт GUI и позволяет красиво сообщить об отсутствии пакета
            from openai import APIConnectionError, APIStatusError, AuthenticationError, OpenAI
        except ImportError:
            self.error_occurred.emit(
                "Библиотека 'openai' не установлена. Выполните: pip install -r requirements.txt"
            )
            return

        full_system = build_system_prompt(self._system_prompt, self._grumpy_mode)
        payload: list[dict[str, str]] = [{"role": "system", "content": full_system}]
        payload.extend(self._messages)

        try:
            client = OpenAI(
                api_key=effective_key,
                base_url=self._base_url,
                timeout=self._timeout,
            )
            completion = client.chat.completions.create(
                model=self._model,
                messages=payload,  # type: ignore[arg-type]
            )

            if self.isInterruptionRequested():
                return

            raw_content = ""
            if completion.choices and completion.choices[0].message:
                raw_content = completion.choices[0].message.content or ""

            emotion, clean_text = parse_emotion_tag(raw_content)
            if not clean_text:
                clean_text = "(Модель вернула пустой ответ)"

            usage = getattr(completion, "usage", None)
            in_tokens = int(getattr(usage, "prompt_tokens", 0) or 0)
            out_tokens = int(getattr(usage, "completion_tokens", 0) or 0)

            self.response_ready.emit(
                ChatResponse(
                    text=clean_text,
                    emotion=emotion,
                    input_tokens=in_tokens,
                    output_tokens=out_tokens,
                    model=self._model,
                )
            )

        except AuthenticationError:
            self.error_occurred.emit(
                "Ошибка авторизации (401): неверный API Key или нет доступа к выбранной модели."
            )
        except APIConnectionError as exc:
            self.error_occurred.emit(
                f"Не удалось подключиться к API ({self._base_url}). "
                f"Проверьте интернет или Base URL.\nДетали: {exc}"
            )
        except APIStatusError as exc:
            detail = getattr(exc, "message", str(exc))
            self.error_occurred.emit(
                f"Сервер API вернул ошибку {exc.status_code}: {detail}"
            )
        except Exception as exc:  # noqa: BLE001
            self.error_occurred.emit(f"Непредвиденная ошибка запроса: {exc}")
