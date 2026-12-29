package dev.pumpkinmc.registrydump;

import com.google.gson.Gson;
import com.google.gson.GsonBuilder;
import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonNull;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import com.google.gson.JsonPrimitive;
import com.mojang.serialization.JsonOps;
import com.simibubi.create.content.processing.recipe.ProcessingOutput;
import com.simibubi.create.content.processing.recipe.ProcessingRecipe;
import io.netty.buffer.Unpooled;
import net.minecraft.SharedConstants;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.core.Holder;
import net.minecraft.core.IdMap;
import net.minecraft.core.Registry;
import net.minecraft.core.component.DataComponents;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.network.RegistryFriendlyByteBuf;
import net.minecraft.resources.ResourceKey;
import net.minecraft.resources.ResourceLocation;
import net.minecraft.server.MinecraftServer;
import net.minecraft.server.packs.resources.Resource;
import net.minecraft.sounds.SoundEvent;
import net.minecraft.world.effect.MobEffectInstance;
import net.minecraft.world.entity.EntityDimensions;
import net.minecraft.world.entity.EntityType;
import net.minecraft.world.food.FoodProperties;
import net.minecraft.world.item.BlockItem;
import net.minecraft.world.item.Item;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.UseAnim;
import net.minecraft.world.item.crafting.Ingredient;
import net.minecraft.world.item.crafting.Recipe;
import net.minecraft.world.item.crafting.RecipeHolder;
import net.minecraft.world.item.crafting.RecipeManager;
import net.minecraft.world.item.crafting.RecipeSerializer;
import net.minecraft.world.item.crafting.RecipeType;
import net.minecraft.world.level.EmptyBlockGetter;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.BushBlock;
import net.minecraft.world.level.block.CropBlock;
import net.minecraft.world.level.block.CrossCollisionBlock;
import net.minecraft.world.level.block.DirectionalBlock;
import net.minecraft.world.level.block.DoorBlock;
import net.minecraft.world.level.block.DoublePlantBlock;
import net.minecraft.world.level.block.EntityBlock;
import net.minecraft.world.level.block.FenceBlock;
import net.minecraft.world.level.block.FenceGateBlock;
import net.minecraft.world.level.block.FireBlock;
import net.minecraft.world.level.block.HorizontalDirectionalBlock;
import net.minecraft.world.level.block.RotatedPillarBlock;
import net.minecraft.world.level.block.SimpleWaterloggedBlock;
import net.minecraft.world.level.block.SlabBlock;
import net.minecraft.world.level.block.SoundType;
import net.minecraft.world.level.block.StairBlock;
import net.minecraft.world.level.block.SupportType;
import net.minecraft.world.level.block.TrapDoorBlock;
import net.minecraft.world.level.block.WallBlock;
import net.minecraft.world.level.block.entity.BlockEntity;
import net.minecraft.world.level.block.entity.BlockEntityType;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.block.state.properties.IntegerProperty;
import net.minecraft.world.level.block.state.properties.Property;
import net.minecraft.world.level.material.PushReaction;
import net.minecraft.world.phys.AABB;
import net.minecraft.world.phys.shapes.VoxelShape;
import net.neoforged.fml.ModContainer;
import net.neoforged.fml.ModList;
import net.neoforged.fml.common.Mod;
import net.neoforged.fml.config.ModConfig;
import net.neoforged.fml.config.ModConfigs;
import net.neoforged.fml.loading.FMLPaths;
import net.neoforged.neoforgespi.language.IModInfo;
import net.neoforged.neoforgespi.locating.IModFile;
import net.neoforged.neoforge.common.NeoForge;
import net.neoforged.neoforge.event.server.ServerStartedEvent;
import org.slf4j.Logger;
import org.slf4j.LoggerFactory;

import java.io.Reader;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Base64;
import java.util.Collection;
import java.util.Comparator;
import java.util.HashSet;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Optional;
import java.util.Set;
import java.util.TreeMap;

/**
 * Writes minified per-mod registry dumps under {@code pumpkin-mods/<mod>.json}
 * (plus {@code _vanilla.json} for vanilla synced-registry IDs), once the first
 * world has started (tags only exist once a world's data packs are loaded).
 * Registers nothing on the network, so it changes nothing about which servers
 * the client can join.
 */
@Mod(PumpkinRegistryDump.MODID)
public final class PumpkinRegistryDump {
    public static final String MODID = "pumpkin_registry_dump";
    /** Format 5: minified per-mod files with name-based entries and block-level defaults. */
    private static final int FORMAT = 5;
    private static final String DIR_NAME = "pumpkin-mods";
    private static final String VANILLA_FILE = "_vanilla.json";
    private static final Logger LOG = LoggerFactory.getLogger("PumpkinRegistryDump");
    /** Minified JSON (no pretty printing) to keep per-mod dumps compact. */
    private static final Gson GSON = new GsonBuilder().create();

    private static boolean written;

    public PumpkinRegistryDump() {
        // The server's life cycle lives on the game bus, not the mod bus.
        NeoForge.EVENT_BUS.addListener(PumpkinRegistryDump::serverStarted);
    }

    private static void serverStarted(ServerStartedEvent event) {
        if (written) {
            return;
        }
        written = true;
        long started = System.currentTimeMillis();
        try {
            Path dir = FMLPaths.GAMEDIR.get().resolve(DIR_NAME);
            Files.createDirectories(dir);
            Map<String, JsonObject> perMod = dumpPerMod(event.getServer());
            try (var existing = Files.list(dir)) {
                for (Path old : existing.toList()) {
                    if (old.getFileName().toString().endsWith(".json")) {
                        Files.deleteIfExists(old);
                    }
                }
            }
            Set<String> usedNames = new HashSet<>();
            for (Map.Entry<String, JsonObject> entry : perMod.entrySet()) {
                String ns = entry.getKey();
                JsonObject obj = entry.getValue();
                String fileName;
                if (ns.equals("minecraft")) {
                    fileName = VANILLA_FILE;
                } else {
                    String displayName = obj.has("name") ? obj.get("name").getAsString() : ns;
                    String slug = slugOf(displayName, ns);
                    if (!usedNames.add(slug)) {
                        slug = slug + "-" + ns;
                        usedNames.add(slug);
                    }
                    fileName = slug + ".json";
                }
                Path path = dir.resolve(fileName);
                Files.writeString(path, GSON.toJson(obj), StandardCharsets.UTF_8);
            }
            LOG.info(
                "wrote {} minified mod dump(s) to {} in {} ms",
                perMod.size(),
                dir,
                System.currentTimeMillis() - started
            );
        } catch (Exception e) {
            LOG.error("could not write the per-mod registry dumps", e);
        }
    }

    private static final class ModBucket {
        final String modId;
        final String displayName;
        final String version;
        final Set<String> bundledModIds = new java.util.LinkedHashSet<>();
        final Map<String, RegistryBucket> registries = new LinkedHashMap<>();
        final JsonObject blocks = new JsonObject();
        final JsonObject items = new JsonObject();
        final JsonObject entities = new JsonObject();
        final JsonObject lootTables = new JsonObject();
        final Map<String, Map<String, List<String>>> tags = new LinkedHashMap<>();
        final JsonArray serverConfigs = new JsonArray();
        final JsonArray processing = new JsonArray();
        final JsonArray recipes = new JsonArray();

        ModBucket(String modId, String displayName, String version) {
            this.modId = modId;
            this.displayName = displayName;
            this.version = version;
            this.bundledModIds.add(modId);
        }

        RegistryBucket registry(String name, boolean sync) {
            return registries.computeIfAbsent(name, ignored -> new RegistryBucket(sync));
        }

        void addTagMember(String kind, String tagId, String member) {
            List<String> list = tags.computeIfAbsent(kind, ignored -> new LinkedHashMap<>())
                .computeIfAbsent(tagId, ignored -> new ArrayList<>());
            if (!list.contains(member)) {
                list.add(member);
            }
        }

        JsonObject toJson(String gameVersion) {
            JsonObject out = new JsonObject();
            out.addProperty("format", FORMAT);
            JsonObject game = new JsonObject();
            game.addProperty("version", gameVersion);
            out.add("game", game);
            out.addProperty("mod", modId);
            if (!modId.equals("minecraft")) {
                if (displayName != null && !displayName.isBlank()) {
                    out.addProperty("name", displayName);
                }
                if (version != null && !version.isBlank()) {
                    out.addProperty("version", version);
                }
                if (bundledModIds.size() > 1) {
                    JsonArray bundled = new JsonArray();
                    for (String id : bundledModIds) {
                        bundled.add(id);
                    }
                    out.add("mods", bundled);
                }
            }

            JsonObject regs = new JsonObject();
            for (Map.Entry<String, RegistryBucket> entry : registries.entrySet()) {
                if (entry.getValue().entries.isEmpty()) {
                    continue;
                }
                JsonObject reg = new JsonObject();
                reg.addProperty("sync", entry.getValue().sync);
                JsonArray arr = new JsonArray();
                for (RegistryEntry item : entry.getValue().entries) {
                    arr.add(array(item.id, item.name));
                }
                reg.add("entries", arr);
                regs.add(entry.getKey(), reg);
            }
            out.add("registries", regs);

            if (!modId.equals("minecraft")) {
                if (blocks.size() > 0) {
                    out.add("blocks", blocks);
                }
                if (items.size() > 0) {
                    out.add("items", items);
                }
                if (entities.size() > 0) {
                    out.add("entities", entities);
                }
                if (lootTables.size() > 0) {
                    out.add("lootTables", lootTables);
                }
                if (!tags.isEmpty()) {
                    JsonObject tagObj = new JsonObject();
                    for (Map.Entry<String, Map<String, List<String>>> kind : tags.entrySet()) {
                        JsonArray list = new JsonArray();
                        for (Map.Entry<String, List<String>> tag : kind.getValue().entrySet()) {
                            JsonArray members = new JsonArray();
                            for (String member : tag.getValue()) {
                                members.add(member);
                            }
                            list.add(array(tag.getKey(), members));
                        }
                        tagObj.add(kind.getKey(), list);
                    }
                    out.add("tags", tagObj);
                }
                if (serverConfigs.size() > 0) {
                    out.add("serverConfigs", serverConfigs);
                }
                if (processing.size() > 0) {
                    out.add("processing", processing);
                }
                if (recipes.size() > 0) {
                    out.add("recipes", recipes);
                }
            }
            return out;
        }
    }

    private static final class RegistryBucket {
        final boolean sync;
        final List<RegistryEntry> entries = new ArrayList<>();

        RegistryBucket(boolean sync) {
            this.sync = sync;
        }
    }

    private record RegistryEntry(int id, String name) {}

    /**
     * Maps every loaded mod id (including nested Jar-in-Jar sub-mods such as
     * `aeronautics`, `simulated`, `offroad` inside `create-aeronautics-bundled`,
     * `ponder` inside `create`, and `veil` inside `sable`) to the top-level
     * shipping mod jar's primary `IModInfo`.
     */
    private static Map<String, IModInfo> buildRootModMap() {
        Map<String, IModInfo> map = new LinkedHashMap<>();
        for (IModInfo info : ModList.get().getMods()) {
            IModFile file = info.getOwningFile().getFile();
            IModFile root = file;
            while (root.getDiscoveryAttributes() != null
                && root.getDiscoveryAttributes().parent() != null) {
                root = root.getDiscoveryAttributes().parent();
            }
            IModInfo rootInfo = root.getModInfos().isEmpty() ? info : root.getModInfos().get(0);
            map.put(info.getModId(), rootInfo);
        }
        return map;
    }

    private static String rootIdOf(Map<String, IModInfo> rootMods, String namespace) {
        if (namespace.equals("minecraft") || namespace.equals("brigadier")) {
            return "minecraft";
        }
        IModInfo root = rootMods.get(namespace);
        return root != null ? root.getModId() : namespace;
    }

    private static ModBucket bucketOf(
        Map<String, ModBucket> buckets,
        Map<String, IModInfo> rootMods,
        String namespace
    ) {
        String rootId = rootIdOf(rootMods, namespace);
        ModBucket bucket = buckets.computeIfAbsent(rootId, id -> {
            IModInfo info = rootMods.get(id);
            if (info == null) {
                Optional<? extends ModContainer> container = ModList.get().getModContainerById(id);
                info = container.map(ModContainer::getModInfo).orElse(null);
            }
            String displayName = info != null ? info.getDisplayName() : id;
            String version = info != null ? info.getVersion().toString() : "";
            return new ModBucket(id, displayName, version);
        });
        if (!namespace.equals("minecraft") && !namespace.equals("brigadier")) {
            bucket.bundledModIds.add(namespace);
        }
        return bucket;
    }

    private static Map<String, JsonObject> dumpPerMod(MinecraftServer server) {
        String version = SharedConstants.getCurrentVersion().getId();
        Map<String, IModInfo> rootMods = buildRootModMap();
        Map<String, ModBucket> buckets = new TreeMap<>();
        bucketOf(buckets, rootMods, "minecraft");

        // 1. Built-in registries split by top-level shipping mod jar, preserving ID order.
        for (var entry : BuiltInRegistries.REGISTRY.entrySet()) {
            String regName = entry.getKey().location().toString();
            Registry<?> registry = entry.getValue();
            boolean sync = registry.doesSync();
            List<RegistryEntry> sorted = new ArrayList<>();
            for (var held : registry.entrySet()) {
                ResourceLocation loc = held.getKey().location();
                int id = registry.getId(loc);
                sorted.add(new RegistryEntry(id, loc.toString()));
            }
            sorted.sort(Comparator.comparingInt(RegistryEntry::id));
            for (RegistryEntry item : sorted) {
                String ns = namespaceOf(item.name);
                String owner = rootIdOf(rootMods, ns);
                if (owner.equals("minecraft") && !sync) {
                    continue;
                }
                bucketOf(buckets, rootMods, ns).registry(regName, sync).entries.add(item);
            }
        }

        // 2. Non-vanilla items (stack size, durability, food, fire resistance, crafting remainder).
        for (Map.Entry<ResourceKey<Item>, Item> held : BuiltInRegistries.ITEM.entrySet()) {
            ResourceLocation loc = held.getKey().location();
            if (loc.getNamespace().equals("minecraft")) {
                continue;
            }
            Item value = held.getValue();
            ItemStack defaultStack = value.getDefaultInstance();
            JsonObject item = new JsonObject();
            int maxStack = value.getDefaultMaxStackSize();
            if (maxStack != 64) {
                item.addProperty("maxStack", maxStack);
            }
            Integer maxDamage = value.components().get(DataComponents.MAX_DAMAGE);
            if (maxDamage != null) {
                item.addProperty("maxDamage", maxDamage);
            }
            if (value.components().has(DataComponents.FIRE_RESISTANT)) {
                item.addProperty("fireResistant", true);
            }
            FoodProperties food = value.components().get(DataComponents.FOOD);
            if (food != null) {
                JsonObject foodJson = new JsonObject();
                foodJson.addProperty("nutrition", food.nutrition());
                foodJson.addProperty("saturation", food.saturation());
                if (food.canAlwaysEat()) {
                    foodJson.addProperty("canAlwaysEat", true);
                }
                if (Math.abs(food.eatSeconds() - 1.6f) > 1.0e-4f) {
                    foodJson.addProperty("eatSeconds", food.eatSeconds());
                }
                if (value.getUseAnimation(defaultStack) == UseAnim.DRINK) {
                    foodJson.addProperty("animation", "drink");
                }
                food.usingConvertsTo().ifPresent(conv -> {
                    if (!conv.isEmpty()) {
                        ResourceLocation convId = BuiltInRegistries.ITEM.getKey(conv.getItem());
                        if (convId != null) {
                            foodJson.addProperty("convertsTo", convId.toString());
                        }
                    }
                });
                if (!food.effects().isEmpty()) {
                    JsonArray effects = new JsonArray();
                    for (FoodProperties.PossibleEffect possible : food.effects()) {
                        MobEffectInstance inst = possible.effect();
                        Optional<ResourceLocation> effectLoc = inst.getEffect().unwrapKey()
                            .map(ResourceKey::location);
                        if (effectLoc.isEmpty()) {
                            continue;
                        }
                        JsonObject eff = new JsonObject();
                        eff.addProperty("id", effectLoc.get().toString());
                        eff.addProperty("duration", inst.getDuration());
                        if (inst.getAmplifier() != 0) {
                            eff.addProperty("amplifier", inst.getAmplifier());
                        }
                        if (Math.abs(possible.probability() - 1.0f) > 1.0e-4f) {
                            eff.addProperty("probability", possible.probability());
                        }
                        if (inst.isAmbient()) {
                            eff.addProperty("ambient", true);
                        }
                        if (!inst.isVisible()) {
                            eff.addProperty("showParticles", false);
                        }
                        if (!inst.showIcon()) {
                            eff.addProperty("showIcon", false);
                        }
                        effects.add(eff);
                    }
                    if (!effects.isEmpty()) {
                        foodJson.add("effects", effects);
                    }
                }
                item.add("food", foodJson);
            }
            if (value instanceof BlockItem blockItem) {
                ResourceLocation blockLoc = BuiltInRegistries.BLOCK.getKey(blockItem.getBlock());
                if (blockLoc != null && !blockLoc.equals(loc)) {
                    item.addProperty("placesBlock", blockLoc.toString());
                }
            }
            if (value.hasCraftingRemainingItem(defaultStack)) {
                ItemStack rem = value.getCraftingRemainingItem(defaultStack);
                if (!rem.isEmpty()) {
                    ResourceLocation remId = BuiltInRegistries.ITEM.getKey(rem.getItem());
                    if (remId != null) {
                        item.addProperty("craftingRemainder", remId.toString());
                    }
                }
            }
            bucketOf(buckets, rootMods, loc.getNamespace()).items.add(loc.toString(), item);
        }

        // 3. Non-vanilla entities.
        for (Map.Entry<ResourceKey<EntityType<?>>, EntityType<?>> held :
            BuiltInRegistries.ENTITY_TYPE.entrySet()) {
            ResourceLocation loc = held.getKey().location();
            if (loc.getNamespace().equals("minecraft")) {
                continue;
            }
            EntityType<?> type = held.getValue();
            EntityDimensions size = type.getDimensions();
            JsonObject entity = new JsonObject();
            entity.addProperty("width", size.width());
            entity.addProperty("height", size.height());
            entity.addProperty("eye", size.eyeHeight());
            entity.addProperty("tracking", type.clientTrackingRange());
            entity.addProperty("interval", type.updateInterval());
            entity.addProperty("fireImmune", type.fireImmune());
            entity.addProperty("summon", type.canSummon());
            entity.addProperty("category", type.getCategory().getName());
            bucketOf(buckets, rootMods, loc.getNamespace()).entities.add(loc.toString(), entity);
        }

        // 4. Non-vanilla blocks with block-level default deduplication & auto-detected behaviours.
        IdMap<BlockState> states = Block.BLOCK_STATE_REGISTRY;
        Map<String, List<BlockState>> blockStates = new LinkedHashMap<>();
        Map<String, Block> blocksByName = new LinkedHashMap<>();
        for (int id = 0; id < states.size(); id++) {
            BlockState state = states.byId(id);
            Block block = state.getBlock();
            ResourceLocation loc = BuiltInRegistries.BLOCK.getKey(block);
            if (loc.getNamespace().equals("minecraft")) {
                continue;
            }
            String name = loc.toString();
            blocksByName.putIfAbsent(name, block);
            blockStates.computeIfAbsent(name, ignored -> new ArrayList<>()).add(state);
        }
        for (Map.Entry<String, List<BlockState>> entry : blockStates.entrySet()) {
            String name = entry.getKey();
            Block block = blocksByName.get(name);
            List<BlockState> stateList = entry.getValue();
            int defaultOffset = Math.max(0, stateList.indexOf(block.defaultBlockState()));

            List<JsonObject> rawStates = new ArrayList<>(stateList.size());
            for (BlockState state : stateList) {
                try {
                    rawStates.add(facts(state));
                } catch (Exception e) {
                    LOG.warn("could not read every fact of {}", name, e);
                    JsonObject fallback = new JsonObject();
                    fallback.add("props", properties(state));
                    rawStates.add(fallback);
                }
            }

            JsonObject blockJson = new JsonObject();
            if (defaultOffset != 0) {
                blockJson.addProperty("default", defaultOffset);
            }
            JsonElement be = blockEntity(block, stateList.get(defaultOffset));
            if (!be.isJsonNull()) {
                blockJson.add("blockEntity", be);
            }
            blockJson.addProperty("resistance", block.getExplosionResistance());

            JsonObject behaviour = detectBehaviour(block, stateList);
            if (behaviour != null && behaviour.size() > 0) {
                blockJson.add("behaviour", behaviour);
            }

            // Hoist shared fields from the first state into block-level `defaults` so
            // individual states only emit fields that differ.
            JsonObject defaults = new JsonObject();
            JsonObject first = rawStates.get(0);
            for (Map.Entry<String, JsonElement> field : first.entrySet()) {
                if (!field.getKey().equals("props")) {
                    defaults.add(field.getKey(), field.getValue());
                }
            }
            blockJson.add("defaults", defaults);

            JsonArray compactStates = new JsonArray();
            for (JsonObject raw : rawStates) {
                JsonObject compact = new JsonObject();
                JsonElement props = raw.get("props");
                if (props != null && props.isJsonObject() && props.getAsJsonObject().size() > 0) {
                    compact.add("props", props);
                }
                for (Map.Entry<String, JsonElement> field : raw.entrySet()) {
                    String key = field.getKey();
                    if (key.equals("props")) {
                        continue;
                    }
                    JsonElement defVal = defaults.get(key);
                    if (defVal == null || !defVal.equals(field.getValue())) {
                        compact.add(key, field.getValue());
                    }
                }
                compactStates.add(compact);
            }
            blockJson.add("states", compactStates);

            bucketOf(buckets, rootMods, namespaceOf(name)).blocks.add(name, blockJson);
        }

        // 5. Tags: every modded member belongs to the member's own shipping mod
        // (so sable.json never references aeronautics/create blocks); vanilla
        // members in a mod tag stay with the tag's shipping mod (`c:` -> neoforge).
        collectTags(buckets, rootMods, "block", BuiltInRegistries.BLOCK);
        collectTags(buckets, rootMods, "entity_type", BuiltInRegistries.ENTITY_TYPE);
        collectTags(buckets, rootMods, "item", BuiltInRegistries.ITEM);

        // 6. Server config files grouped by shipping mod jar.
        for (ModConfig config : ModConfigs.getConfigSet(ModConfig.Type.SERVER)) {
            String modId = config.getModId();
            if (modId == null || modId.isEmpty() || modId.equals("minecraft")) {
                continue;
            }
            bucketOf(buckets, rootMods, modId).serverConfigs.add(config.getFileName());
        }

        // 7. Create processing recipes grouped by shipping mod jar.
        if (ModList.get().isLoaded("create")) {
            CreateRecipes.write(server.getRecipeManager(), buckets, rootMods);
        }

        // 8. Modded / overridden recipes grouped by shipping mod jar.
        collectRecipes(server, buckets, rootMods);

        // 9. Modded block loot tables grouped by shipping mod jar.
        collectBlockLootTables(server, buckets, rootMods);

        Map<String, JsonObject> out = new LinkedHashMap<>();
        // Record the dump's block registration order by shipping mod jar so full
        // packs preserve identical numeric IDs.
        List<String> order = new ArrayList<>();
        List<Map.Entry<ResourceKey<Block>, Block>> blockEntries =
            new ArrayList<>(BuiltInRegistries.BLOCK.entrySet());
        blockEntries.sort(Comparator.comparingInt(e -> BuiltInRegistries.BLOCK.getId(e.getValue())));
        for (Map.Entry<ResourceKey<Block>, Block> held : blockEntries) {
            String ns = held.getKey().location().getNamespace();
            String owner = rootIdOf(rootMods, ns);
            if (!owner.equals("minecraft") && !order.contains(owner)) {
                order.add(owner);
            }
        }
        for (Map.Entry<String, ModBucket> entry : buckets.entrySet()) {
            JsonObject obj = entry.getValue().toJson(version);
            int idx = order.indexOf(entry.getKey());
            if (idx >= 0) {
                obj.addProperty("loadOrder", idx);
            }
            out.put(entry.getKey(), obj);
        }
        return out;
    }

    /**
     * Infers declarative static-block behaviour metadata from the Java Block
     * class hierarchy and state properties so decorative/building mods work out
     * of the box without custom WASM or Rust code.
     */
    private static JsonObject detectBehaviour(Block block, List<BlockState> states) {
        JsonObject b = new JsonObject();
        BlockState def = block.defaultBlockState();
        Map<String, Property<?>> propsByName = new LinkedHashMap<>();
        for (Property<?> prop : def.getProperties()) {
            propsByName.put(prop.getName(), prop);
        }

        if (block instanceof SimpleWaterloggedBlock || propsByName.containsKey("waterlogged")) {
            b.addProperty("waterlogged", true);
        }

        if (block instanceof StairBlock) {
            b.addProperty("facing", "horizontal_away");
            b.addProperty("half", true);
            b.addProperty("shape", "stairs");
            return b;
        }
        if (block instanceof SlabBlock) {
            b.addProperty("shape", "slab");
            return b;
        }
        if (block instanceof DoorBlock) {
            b.addProperty("facing", "horizontal_away");
            b.addProperty("shape", "tall");
            JsonObject toggle = new JsonObject();
            toggle.addProperty("property", "open");
            toggle.addProperty("redstone", true);
            b.add("toggle", toggle);
            return b;
        }
        if (block instanceof TrapDoorBlock) {
            b.addProperty("facing", "horizontal");
            b.addProperty("half", true);
            JsonObject toggle = new JsonObject();
            toggle.addProperty("property", "open");
            toggle.addProperty("redstone", true);
            b.add("toggle", toggle);
            return b;
        }
        if (block instanceof FenceGateBlock) {
            b.addProperty("facing", "horizontal_away");
            JsonObject toggle = new JsonObject();
            toggle.addProperty("property", "open");
            toggle.addProperty("redstone", true);
            b.add("toggle", toggle);
            return b;
        }
        if (block instanceof FenceBlock || block instanceof WallBlock || block instanceof CrossCollisionBlock) {
            b.addProperty("shape", "horizontal_connect");
            b.add("connectTo", array("same", "solid"));
            return b;
        }
        if (block instanceof DoublePlantBlock) {
            b.addProperty("shape", "tall");
            return b;
        }
        if (block instanceof CropBlock crop) {
            JsonObject cropJson = new JsonObject();
            int maxAge = crop.getMaxAge();
            String ageProp = "age";
            for (Property<?> prop : def.getProperties()) {
                if (prop instanceof IntegerProperty intProp) {
                    int propMax = intProp.getPossibleValues().stream()
                        .mapToInt(Integer::intValue)
                        .max()
                        .orElse(-1);
                    if (propMax == maxAge) {
                        ageProp = prop.getName();
                        if (ageProp.equals("age")) {
                            break;
                        }
                    }
                }
            }
            if (!ageProp.equals("age")) {
                cropJson.addProperty("ageProperty", ageProp);
            }
            if (maxAge != 7) {
                cropJson.addProperty("maxAge", maxAge);
            }
            b.add("crop", cropJson);
            return b;
        }
        if (block instanceof BushBlock) {
            JsonObject plantJson = new JsonObject();
            plantJson.addProperty("soil", "bush");
            b.add("plant", plantJson);
            return b;
        }
        if (block instanceof RotatedPillarBlock && propsByName.containsKey("axis")) {
            b.addProperty("axis", "clicked_face");
            return b;
        }
        if (block instanceof HorizontalDirectionalBlock && propsByName.containsKey("facing")) {
            b.addProperty("facing", "horizontal");
        } else if (block instanceof DirectionalBlock && propsByName.containsKey("facing")) {
            b.addProperty("facing", "all");
        } else if (propsByName.containsKey("facing")) {
            Property<?> facing = propsByName.get("facing");
            boolean hasVertical = facing.getPossibleValues().stream()
                .map(Object::toString)
                .anyMatch(v -> v.equals("up") || v.equals("down"));
            b.addProperty("facing", hasVertical ? "all" : "horizontal");
        } else if (propsByName.containsKey("axis")) {
            b.addProperty("axis", "clicked_face");
        }

        if (propsByName.containsKey("half")) {
            Property<?> half = propsByName.get("half");
            boolean topBottom = half.getPossibleValues().stream()
                .map(Object::toString)
                .anyMatch(v -> v.equals("top") || v.equals("bottom"));
            if (topBottom) {
                b.addProperty("half", true);
            }
        }
        return b;
    }

    private static <T> void collectTags(
        Map<String, ModBucket> buckets,
        Map<String, IModInfo> rootMods,
        String kind,
        Registry<T> registry
    ) {
        registry.getTags().forEach(pair -> {
            ResourceLocation tagLoc = pair.getFirst().location();
            String tagId = tagLoc.toString();
            String tagNs = tagLoc.getNamespace();
            pair.getSecond().stream()
                .map(Holder::value)
                .map(registry::getKey)
                .filter(loc -> loc != null)
                .forEach(loc -> {
                    String mns = loc.getNamespace();
                    if (!mns.equals("minecraft")) {
                        // Any modded member belongs to the member's own shipping mod,
                        // so e.g. sable.json never references aeronautics/create blocks.
                        bucketOf(buckets, rootMods, mns).addTagMember(kind, tagId, loc.toString());
                    } else if (!tagNs.equals("minecraft")) {
                        // Vanilla member inside a mod/convention tag belongs to the tag's
                        // shipping mod (`c:*` convention tags belong to NeoForge).
                        String owner = tagNs.equals("c") || !ModList.get().isLoaded(tagNs)
                            ? "neoforge"
                            : tagNs;
                        bucketOf(buckets, rootMods, owner).addTagMember(kind, tagId, loc.toString());
                    }
                });
        });
    }

    /** The first serializer id past vanilla's. */
    private static final int VANILLA_RECIPE_SERIALIZERS = 23;

    private static void collectRecipes(
        MinecraftServer server,
        Map<String, ModBucket> buckets,
        Map<String, IModInfo> rootMods
    ) {
        RecipeManager manager = server.getRecipeManager();
        Registry<RecipeSerializer<?>> serializers = BuiltInRegistries.RECIPE_SERIALIZER;
        RegistryFriendlyByteBuf buffer = new RegistryFriendlyByteBuf(Unpooled.buffer(), server.registryAccess());
        for (RecipeHolder<?> holder : manager.getAllRecipesFor(RecipeType.CRAFTING)) {
            writeRecipe(holder, serializers, buffer, buckets, rootMods);
        }
        for (RecipeType<?> type : BuiltInRegistries.RECIPE_TYPE) {
            if (type == RecipeType.CRAFTING) {
                continue;
            }
            for (RecipeHolder<?> holder : allOf(manager, type)) {
                writeRecipe(holder, serializers, buffer, buckets, rootMods);
            }
        }
    }

    @SuppressWarnings({"rawtypes", "unchecked"})
    private static Collection<RecipeHolder<?>> allOf(RecipeManager manager, RecipeType<?> type) {
        return (Collection) manager.getAllRecipesFor((RecipeType) type);
    }

    @SuppressWarnings({"rawtypes", "unchecked"})
    private static void writeRecipe(
        RecipeHolder<?> holder,
        Registry<RecipeSerializer<?>> serializers,
        RegistryFriendlyByteBuf buffer,
        Map<String, ModBucket> buckets,
        Map<String, IModInfo> rootMods
    ) {
        Recipe<?> recipe = holder.value();
        RecipeSerializer<?> serializer = recipe.getSerializer();
        ResourceLocation serializerId = serializers.getKey(serializer);
        if (serializerId == null) {
            return;
        }
        boolean vanillaSerializer = serializerId.getNamespace().equals("minecraft")
            && serializers.getId(serializer) < VANILLA_RECIPE_SERIALIZERS;
        if (vanillaSerializer && holder.id().getNamespace().equals("minecraft")) {
            return;
        }
        JsonObject json = new JsonObject();
        json.addProperty("id", holder.id().toString());
        json.addProperty("serializer", serializerId.toString());
        if (vanillaSerializer) {
            JsonElement encoded = jsonOf((RecipeSerializer) serializer, recipe);
            if (encoded == null) {
                LOG.warn("could not write recipe {}", holder.id());
                return;
            }
            json.addProperty("json", encoded.toString());
        } else {
            buffer.clear();
            encode((RecipeSerializer) serializer, buffer, recipe);
            json.addProperty("bytes", Base64.getEncoder().encodeToString(copyOfWritten(buffer)));
        }
        String owner = holder.id().getNamespace();
        if (owner.equals("minecraft")) {
            owner = serializerId.getNamespace();
        }
        bucketOf(buckets, rootMods, owner).recipes.add(json);
    }

    private static void collectBlockLootTables(
        MinecraftServer server,
        Map<String, ModBucket> buckets,
        Map<String, IModInfo> rootMods
    ) {
        Map<ResourceLocation, Resource> resources = server.getResourceManager()
            .listResources("loot_table/blocks", rl -> rl.getPath().endsWith(".json"));
        for (Map.Entry<ResourceLocation, Resource> entry : resources.entrySet()) {
            ResourceLocation loc = entry.getKey();
            if (loc.getNamespace().equals("minecraft")) {
                continue;
            }
            String path = loc.getPath();
            if (!path.startsWith("loot_table/") || !path.endsWith(".json")) {
                continue;
            }
            String rel = path.substring("loot_table/".length(), path.length() - ".json".length());
            String key = loc.getNamespace() + ":" + rel;
            try (Reader reader = entry.getValue().openAsReader()) {
                JsonElement parsed = JsonParser.parseReader(reader);
                if (parsed != null && parsed.isJsonObject()) {
                    bucketOf(buckets, rootMods, loc.getNamespace()).lootTables.add(key, parsed);
                }
            } catch (Exception e) {
                LOG.warn("could not read block loot table {}", key, e);
            }
        }
    }

    private static <T extends Recipe<?>> JsonElement jsonOf(RecipeSerializer<T> serializer, Recipe<?> recipe) {
        return serializer.codec().encoder().encodeStart(JsonOps.INSTANCE, (T) recipe).result().orElse(null);
    }

    private static <T extends Recipe<?>> void encode(RecipeSerializer<T> serializer, RegistryFriendlyByteBuf buffer, Recipe<?> recipe) {
        serializer.streamCodec().encode(buffer, (T) recipe);
    }

    private static byte[] copyOfWritten(RegistryFriendlyByteBuf buffer) {
        byte[] bytes = new byte[buffer.readableBytes()];
        buffer.getBytes(0, bytes);
        return bytes;
    }

    private static final class CreateRecipes {
        static void write(
            RecipeManager manager,
            Map<String, ModBucket> buckets,
            Map<String, IModInfo> rootMods
        ) {
            for (RecipeType<?> type : BuiltInRegistries.RECIPE_TYPE) {
                write(manager, type, buckets, rootMods);
            }
        }

        @SuppressWarnings({"rawtypes", "unchecked"})
        private static void write(
            RecipeManager manager,
            RecipeType<?> type,
            Map<String, ModBucket> buckets,
            Map<String, IModInfo> rootMods
        ) {
            for (RecipeHolder<?> holder : (Collection<RecipeHolder<?>>) manager.getAllRecipesFor((RecipeType) type)) {
                if (!(holder.value() instanceof ProcessingRecipe<?, ?> recipe)) {
                    continue;
                }
                JsonObject json = new JsonObject();
                json.addProperty("type", BuiltInRegistries.RECIPE_TYPE.getKey(type).toString());
                json.addProperty("id", holder.id().toString());
                JsonArray ingredients = new JsonArray();
                for (Ingredient ingredient : recipe.getIngredients()) {
                    JsonArray items = new JsonArray();
                    for (ItemStack item : ingredient.getItems()) {
                        items.add(BuiltInRegistries.ITEM.getKey(item.getItem()).toString());
                    }
                    ingredients.add(items);
                }
                json.add("ingredients", ingredients);
                JsonArray results = new JsonArray();
                for (ProcessingOutput output : recipe.getRollableResults()) {
                    JsonObject result = new JsonObject();
                    result.addProperty("item", BuiltInRegistries.ITEM.getKey(output.getStack().getItem()).toString());
                    result.addProperty("count", output.getStack().getCount());
                    result.addProperty("chance", output.getChance());
                    results.add(result);
                }
                json.add("results", results);
                json.addProperty("time", recipe.getProcessingDuration());
                String owner = holder.id().getNamespace();
                if (owner.equals("minecraft")) {
                    owner = "create";
                }
                bucketOf(buckets, rootMods, owner).processing.add(json);
            }
        }
    }

    private static String namespaceOf(String id) {
        int colon = id.indexOf(':');
        return colon > 0 ? id.substring(0, colon) : "minecraft";
    }

    private static String slugOf(String displayName, String fallbackModId) {
        if (displayName == null || displayName.isBlank()) {
            return fallbackModId;
        }
        String slug = displayName.toLowerCase(Locale.ROOT)
            .replaceAll("[^a-z0-9]+", "-")
            .replaceAll("^-+|-+$", "");
        return slug.isEmpty() ? fallbackModId : slug;
    }

    /** What the server asks of one block state; `nothing` answers for the world around it. */
    private static JsonObject facts(BlockState state) {
        EmptyBlockGetter nothing = EmptyBlockGetter.INSTANCE;
        BlockPos origin = BlockPos.ZERO;
        JsonObject facts = new JsonObject();
        facts.add("props", properties(state));
        Block block = state.getBlock();
        Direction[] sides = {
            Direction.DOWN, Direction.UP, Direction.NORTH, Direction.SOUTH, Direction.WEST, Direction.EAST
        };
        facts.add("shape", boxes(state.getCollisionShape(nothing, origin)));
        facts.add("outline", boxes(state.getShape(nothing, origin)));
        facts.addProperty("light", state.getLightEmission());
        facts.addProperty("opacity", state.getLightBlock(nothing, origin));
        facts.addProperty("sky", state.propagatesSkylightDown(nothing, origin));
        facts.addProperty("solidRender", state.isSolidRender(nothing, origin));
        facts.addProperty("solid", state.isSolid());
        facts.addProperty("fullCube", state.isCollisionShapeFullBlock(nothing, origin));
        facts.addProperty("canOcclude", state.canOcclude());
        facts.addProperty("toolRequired", state.requiresCorrectToolForDrops());
        facts.addProperty("analog", state.hasAnalogOutputSignal());
        facts.add("centerSturdy", array(
            state.isFaceSturdy(nothing, origin, Direction.DOWN, SupportType.CENTER),
            state.isFaceSturdy(nothing, origin, Direction.UP, SupportType.CENTER)));
        JsonArray sturdy = new JsonArray();
        JsonArray skip = new JsonArray();
        for (Direction side : sides) {
            sturdy.add(state.isFaceSturdy(nothing, origin, side));
            skip.add(state.skipRendering(state, side));
        }
        facts.add("sturdy", sturdy);
        facts.add("skip", skip);
        facts.addProperty("liquid", state.liquid());
        facts.addProperty("air", state.isAir());
        facts.addProperty("replaceable", state.canBeReplaced());
        facts.addProperty("randomTick", state.isRandomlyTicking());
        facts.addProperty("push", nameOf(state.getPistonPushReaction()));
        facts.addProperty("hardness", state.getDestroySpeed(nothing, origin));
        facts.addProperty("mapColor", state.getMapColor(nothing, origin).id);
        facts.addProperty("friction", block.getFriction());
        facts.addProperty("ignite", ((FireBlock) Blocks.FIRE).getIgniteOdds(state));
        facts.addProperty("burn", ((FireBlock) Blocks.FIRE).getBurnOdds(state));
        SoundType sound = state.getSoundType();
        JsonObject soundFacts = new JsonObject();
        soundFacts.addProperty("volume", sound.getVolume());
        soundFacts.addProperty("pitch", sound.getPitch());
        soundFacts.add("break", location(sound.getBreakSound()));
        soundFacts.add("step", location(sound.getStepSound()));
        soundFacts.add("place", location(sound.getPlaceSound()));
        soundFacts.add("hit", location(sound.getHitSound()));
        soundFacts.add("fall", location(sound.getFallSound()));
        facts.add("sound", soundFacts);
        return facts;
    }

    private static JsonObject properties(BlockState state) {
        JsonObject props = new JsonObject();
        for (Map.Entry<Property<?>, Comparable<?>> value : state.getValues().entrySet()) {
            props.addProperty(value.getKey().getName(), nameOf(value.getKey(), value.getValue()));
        }
        return props;
    }

    private static JsonElement blockEntity(Block block, BlockState state) {
        if (!(block instanceof EntityBlock entity)) {
            return JsonNull.INSTANCE;
        }
        try {
            BlockEntity blockEntity = entity.newBlockEntity(BlockPos.ZERO, state);
            if (blockEntity == null) {
                return JsonNull.INSTANCE;
            }
            BlockEntityType<?> type = blockEntity.getType();
            return location(BuiltInRegistries.BLOCK_ENTITY_TYPE.getKey(type));
        } catch (Exception e) {
            LOG.warn("could not tell the block entity of {}", BuiltInRegistries.BLOCK.getKey(block), e);
            return JsonNull.INSTANCE;
        }
    }

    private static JsonArray boxes(VoxelShape shape) {
        JsonArray boxes = new JsonArray();
        for (AABB box : shape.toAabbs()) {
            boxes.add(array(box.minX, box.minY, box.minZ, box.maxX, box.maxY, box.maxZ));
        }
        return boxes;
    }

    @SuppressWarnings({"rawtypes", "unchecked"})
    private static String nameOf(Property property, Comparable value) {
        return property.getName(value);
    }

    private static String nameOf(PushReaction reaction) {
        return switch (reaction) {
            case NORMAL -> "normal";
            case DESTROY -> "destroy";
            case BLOCK -> "block";
            case IGNORE -> "ignore";
            case PUSH_ONLY -> "push_only";
        };
    }

    private static JsonElement location(SoundEvent sound) {
        return sound == null ? JsonNull.INSTANCE : new JsonPrimitive(sound.getLocation().toString());
    }

    private static JsonElement location(ResourceLocation location) {
        return location == null ? JsonNull.INSTANCE : new JsonPrimitive(location.toString());
    }

    private static JsonArray array(Object... values) {
        JsonArray array = new JsonArray();
        for (Object value : values) {
            switch (value) {
                case Integer i -> array.add(i);
                case Double d -> array.add(d);
                case Boolean b -> array.add(b);
                case String s -> array.add(s);
                case JsonElement e -> array.add(e);
                case null -> array.add(JsonNull.INSTANCE);
                default -> throw new IllegalArgumentException("cannot write " + value.getClass());
            }
        }
        return array;
    }
}
