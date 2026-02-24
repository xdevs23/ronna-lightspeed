// Imports every stdlib package so `deno cache` vendors them all.
// This file is not used at runtime — only for vendoring.
// Some packages don't have a top-level export, so we import subpaths.

import "@std/assert";
import "@std/async";
import "@std/bytes";
import "@std/cli";
import "@std/collections";
import "@std/crypto";
import "@std/csv";
import "@std/data-structures";
import "@std/datetime";
import "@std/dotenv";
import "@std/encoding";
import "@std/fmt/bytes";
import "@std/fmt/colors";
import "@std/fmt/duration";
import "@std/fmt/printf";
import "@std/front-matter";
import "@std/fs";
import "@std/html";
import "@std/http";
import "@std/ini";
import "@std/io";
import "@std/json";
import "@std/jsonc";
import "@std/log";
import "@std/media-types";
import "@std/msgpack";
import "@std/net";
import "@std/path";
import "@std/regexp";
import "@std/semver";
import "@std/streams";
import "@std/tar";
import "@std/text";
import "@std/toml";
import "@std/ulid";
import "@std/uuid";
import "@std/xml";
import "@std/yaml";
