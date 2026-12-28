<?php
// Minimal subset of the Axolotl-PM 5 plugin API for QueryRegenerateEvent listeners.
declare(strict_types=1);

namespace pocketmine\network\query {
    final class QueryInfo {
        public function __construct(private array $data) {}
        public function getPlayerCount(): int { return $this->data['players']; }
        public function setPlayerCount(int $count): void { $this->data['players'] = $count; }
        public function getMaxPlayerCount(): int { return $this->data['max_players']; }
        public function setMaxPlayerCount(int $count): void { $this->data['max_players'] = $count; }
        public function getServerName(): string { return $this->data['name']; }
        public function setServerName(string $name): void { $this->data['name'] = $name; }
        public function getWorld(): string { return $this->data['world']; }
        public function setWorld(string $world): void { $this->data['world'] = $world; }
        public function canListPlugins(): bool { return $this->data['list_plugins']; }
        public function setListPlugins(bool $list): void { $this->data['list_plugins'] = $list; }
        public function export(): array { return $this->data; }
    }
}
namespace pocketmine\event {
    interface Listener {}
    abstract class Event {
        final public function getEventName(): string { return static::class; }
    }
}
namespace pocketmine\event\server {
    use pocketmine\network\query\QueryInfo;
    abstract class ServerEvent extends \pocketmine\event\Event {}
    class QueryRegenerateEvent extends ServerEvent {
        public function __construct(private QueryInfo $queryInfo) {}
        public function getQueryInfo(): QueryInfo { return $this->queryInfo; }
    }
}
namespace pocketmine\plugin {
    use pocketmine\Server;
    use pocketmine\event\Listener;
    use pocketmine\event\server\QueryRegenerateEvent;

    interface Plugin {}
    abstract class PluginBase implements Plugin {
        private bool $enabled = false;
        final public function __construct(private Server $server, private string $name) {
            $this->onLoad();
        }
        protected function onLoad(): void {}
        protected function onEnable(): void {}
        protected function onDisable(): void {}
        final public function getName(): string { return $this->name; }
        final public function getServer(): Server { return $this->server; }
        final public function isEnabled(): bool { return $this->enabled; }
        final public function isDisabled(): bool { return !$this->enabled; }
        final public function onEnableStateChange(bool $enabled): void {
            if ($this->enabled === $enabled) return;
            $this->enabled = $enabled;
            if ($enabled) $this->onEnable();
            else $this->onDisable();
        }
    }

    final class PluginManager {
        private array $handlers = [];
        public function registerEvents(Listener $listener, Plugin $plugin): void {
            foreach ((new \ReflectionObject($listener))->getMethods(\ReflectionMethod::IS_PUBLIC) as $method) {
                if ($method->isStatic() || $method->getNumberOfParameters() !== 1) continue;
                $type = $method->getParameters()[0]->getType();
                if (!$type instanceof \ReflectionNamedType || $type->getName() !== QueryRegenerateEvent::class) continue;
                if (str_contains($method->getDocComment() ?: '', '@notHandler')) continue;
                $this->handlers[] = $method->getClosure($listener);
            }
        }
        public function dispatch(QueryRegenerateEvent $event): void {
            foreach ($this->handlers as $handler) $handler($event);
        }
    }
}
namespace pocketmine {
    use pocketmine\plugin\PluginManager;
    final class Server {
        public function __construct(private PluginManager $manager, private int $max, private string $motd) {}
        public function getPluginManager(): PluginManager { return $this->manager; }
        public function getMaxPlayers(): int { return $this->max; }
        public function getMotd(): string { return $this->motd; }
        public function getOnlinePlayers(): array { return []; }
        public function getName(): string { return "Axolotl-PM"; }
        public function getApiVersion(): string { return "5.53.1"; }
    }
}
namespace {
    use pocketmine\event\server\QueryRegenerateEvent;
    use pocketmine\network\query\QueryInfo;
    use pocketmine\plugin\PluginBase;
    use pocketmine\plugin\PluginManager;

    // Keep plugin echo/print output separate from the line protocol.
    ob_start(static function (string $text): string { fwrite(STDERR, $text); return ''; }, 1);
    function respond(array $data): void {
        fwrite(STDOUT, json_encode($data, JSON_THROW_ON_ERROR) . "\n");
    }
    $plugin = null;
    try {
        $archive = new Phar($argv[1]);
        $manifest = yaml_parse($archive['plugin.yml']->getContent());
        $name = $manifest['name'] ?? '';
        $main = $manifest['main'] ?? '';
        $version = (string) ($manifest['version'] ?? '');
        if (!preg_match('/^[A-Za-z0-9_. -]+$/D', $name) || $version === '' || $main === '') {
            throw new RuntimeException('Invalid plugin.yml');
        }
        $supported = false;
        foreach ((array) ($manifest['api'] ?? []) as $api) {
            if (str_starts_with((string)$api, '5.') && version_compare((string)$api, '5.53.1', '<=')) $supported = true;
        }
        if (!$supported || !empty($manifest['depend'])) throw new RuntimeException('Requires a standalone API 5 plugin');
        $prefix = trim($manifest['src-namespace-prefix'] ?? '', '\\');
        spl_autoload_register(static function (string $class) use ($archive, $prefix): void {
            if ($prefix !== '') {
                if (!str_starts_with($class, $prefix . '\\')) return;
                $class = substr($class, strlen($prefix) + 1);
            }
            $path = 'src/' . str_replace('\\', '/', $class) . '.php';
            if (isset($archive[$path])) require $archive[$path]->getPathname();
        });
        if (!is_subclass_of($main, PluginBase::class)) throw new RuntimeException('Expected a PluginBase subclass');
        $manager = new PluginManager();
        $server = new pocketmine\Server($manager, (int)$argv[2], $argv[3]);
        $plugin = new $main($server, $name);
        $plugin->onEnableStateChange(true);
        respond([$name, $version]);
        while (($line = fgets(STDIN)) !== false) {
            $info = new QueryInfo(json_decode($line, true, 8, JSON_THROW_ON_ERROR));
            $manager->dispatch(new QueryRegenerateEvent($info));
            respond($info->export());
        }
    } catch (Throwable $e) {
        fwrite(STDERR, $e->getMessage() . "\n");
    } finally {
        $plugin?->onEnableStateChange(false);
    }
}
