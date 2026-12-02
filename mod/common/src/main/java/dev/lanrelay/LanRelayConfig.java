package dev.lanrelay;

import com.google.gson.Gson;
import com.google.gson.GsonBuilder;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import com.google.gson.JsonPrimitive;

import java.io.IOException;
import java.io.Reader;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;

/**
 * {@code config/lanrelay.json}. Created with defaults if missing. A malformed file is never overwritten;
 * a warning is logged and defaults are used instead.
 */
public record LanRelayConfig(boolean enabled, String relayHost, int controlPort, String token) {
    public static final String FILE_NAME = "lanrelay.json";
    public static final LanRelayConfig DEFAULTS = new LanRelayConfig(true, "relay.example.com", 25575, null);

    private static final Gson GSON = new GsonBuilder().setPrettyPrinting().serializeNulls().create();

    public static LanRelayConfig load(Path configDir) {
        Path file = configDir.resolve(FILE_NAME);
        if (!Files.exists(file)) {
            writeDefaults(file);
            return DEFAULTS;
        }
        try (Reader reader = Files.newBufferedReader(file, StandardCharsets.UTF_8)) {
            JsonElement root = JsonParser.parseReader(reader);
            if (!root.isJsonObject()) {
                throw new IllegalArgumentException("top level is not a JSON object");
            }
            return fromJson(root.getAsJsonObject());
        } catch (Exception e) {
            LanRelayCommon.LOGGER.warn("Malformed {} ({}); using defaults. The file was not modified.", file, e.getMessage());
            return DEFAULTS;
        }
    }

    private static LanRelayConfig fromJson(JsonObject obj) {
        boolean enabled = DEFAULTS.enabled;
        String relayHost = DEFAULTS.relayHost;
        int controlPort = DEFAULTS.controlPort;
        String token = DEFAULTS.token;

        if (obj.has("enabled")) {
            enabled = primitive(obj, "enabled").isBoolean() ? obj.get("enabled").getAsBoolean() : fail("enabled must be a boolean");
        }
        if (obj.has("relayHost")) {
            JsonPrimitive p = primitive(obj, "relayHost");
            if (!p.isString() || p.getAsString().isBlank()) {
                fail("relayHost must be a non-empty string");
            }
            relayHost = p.getAsString().trim();
        }
        if (obj.has("controlPort")) {
            JsonPrimitive p = primitive(obj, "controlPort");
            if (!p.isNumber()) {
                fail("controlPort must be a number");
            }
            double d = p.getAsDouble();
            if (d != Math.rint(d) || d < 1 || d > 65535) {
                fail("controlPort must be an integer in 1..65535");
            }
            controlPort = (int) d;
        }
        if (obj.has("token") && !obj.get("token").isJsonNull()) {
            JsonPrimitive p = primitive(obj, "token");
            if (!p.isString()) {
                fail("token must be a string or null");
            }
            // An empty string is treated as "no token" (sent as null).
            token = p.getAsString().isEmpty() ? null : p.getAsString();
        }
        return new LanRelayConfig(enabled, relayHost, controlPort, token);
    }

    private static JsonPrimitive primitive(JsonObject obj, String field) {
        JsonElement e = obj.get(field);
        if (e == null || !e.isJsonPrimitive()) {
            fail(field + " has the wrong type");
        }
        return e.getAsJsonPrimitive();
    }

    private static <T> T fail(String message) {
        throw new IllegalArgumentException(message);
    }

    private static void writeDefaults(Path file) {
        JsonObject obj = new JsonObject();
        obj.addProperty("enabled", DEFAULTS.enabled);
        obj.addProperty("relayHost", DEFAULTS.relayHost);
        obj.addProperty("controlPort", DEFAULTS.controlPort);
        obj.add("token", com.google.gson.JsonNull.INSTANCE);
        try {
            Files.createDirectories(file.getParent());
            Files.writeString(file, GSON.toJson(obj) + System.lineSeparator(), StandardCharsets.UTF_8);
            LanRelayCommon.LOGGER.info("Created default config {}", file);
        } catch (IOException e) {
            LanRelayCommon.LOGGER.warn("Could not write default config {}: {}", file, e.toString());
        }
    }
}
