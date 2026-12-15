import { describe, expect, it } from "vitest";
import {
  SLASH_COMMANDS,
  extractAtMentions,
  findSlashCommand,
  formatCommandsHelp,
  matchAtMention,
  matchSlashArgAutocomplete,
  matchSlashAutocomplete,
  parseSlashInput,
  tokenizeAtMentions,
} from "../src/js/chatCommands.js";

describe("OpenCode slash commands and @file mentions", () => {
  it("parses commands, aliases, and arguments", () => {
    const p1 = parseSlashInput("/model gpt-4.1");
    expect(p1?.command?.name).toBe("model");
    expect(p1?.argText).toBe("gpt-4.1");
    expect(p1?.args).toEqual(["gpt-4.1"]);

    const p2 = parseSlashInput("/thinking high");
    expect(p2?.command?.name).toBe("effort");
    expect(p2?.argText).toBe("high");

    const p3 = parseSlashInput("/perms external_directory ask");
    expect(p3?.command?.name).toBe("permissions");
    expect(p3?.args).toEqual(["external_directory", "ask"]);

    expect(parseSlashInput("plain message")).toBeNull();
    expect(findSlashCommand("cd")?.name).toBe("workdir");
  });

  it("matches slash autocomplete only while typing command token", () => {
    const m1 = matchSlashAutocomplete("/ef", 3);
    expect(m1?.items.map((i) => i.name)).toContain("effort");

    const m2 = matchSlashAutocomplete("/", 1);
    expect(m2?.items.length).toBe(SLASH_COMMANDS.length);

    expect(matchSlashAutocomplete("/effort high", 12)).toBeNull();
  });

  it("detects active @file mentions and extracts paths without emails", () => {
    const active = matchAtMention("check @src/js/ch", 16);
    expect(active).toEqual({ query: "src/js/ch", start: 6, end: 16 });
    expect(matchAtMention("email user@example.com", 22)).toBeNull();

    const files = extractAtMentions("Compare @src/js/chat.js and @hub.html, ignore a@b.com and dup @src/js/chat.js.");
    expect(files).toEqual(["src/js/chat.js", "hub.html"]);
  });

  it("renders localized help text", () => {
    expect(formatCommandsHelp("en")).toContain("/effort");
    expect(formatCommandsHelp("en")).toContain("@path/to/file");
    expect(formatCommandsHelp("ru")).toContain("Доступные команды");
  });

  it("autocompletes slash command arguments for Tab completion", () => {
    const eff = matchSlashArgAutocomplete("/effort p", 9, { efforts: ["low", "high", "max"] });
    expect(eff?.items.map((i) => i.main)).toEqual(["probe"]);

    const permKey = matchSlashArgAutocomplete("/permissions ext", 16, { toolKeys: ["external_directory", "read_file"] });
    expect(permKey?.items.map((i) => i.main)).toEqual(["external_directory"]);

    const permVal = matchSlashArgAutocomplete("/permissions read_file a", 24, { toolKeys: ["read_file"] });
    expect(permVal?.items.map((i) => i.main)).toEqual(["ask", "allow"]);

    const lang = matchSlashArgAutocomplete("/lang ", 6, {});
    expect(lang?.items.map((i) => i.main)).toEqual(["en", "ru"]);
  });

  it("tokenizes @file mentions without highlighting email addresses", () => {
    const tokens = tokenizeAtMentions("See @src/js/chat.js and user@example.com!");
    expect(tokens).toEqual([
      { type: "text", value: "See " },
      { type: "mention", value: "@src/js/chat.js" },
      { type: "text", value: " and user@example.com!" },
    ]);
  });
});
