<?php
// Run the upstream serializers without booting a world or loading PMMP extensions.
declare(strict_types=1);

namespace pmmp\encoding {
    final class LE {
        public static function packUnsignedShort(int $value): string { return pack('v', $value); }
    }
}
namespace pocketmine\network\mcpe\protocol {
    // Locked BedrockProtocol b524414.
    final class ProtocolInfo {
        public const CURRENT_PROTOCOL = 2259;
        public const MINECRAFT_VERSION_NETWORK = '1.26.70';
    }
}
namespace pocketmine\player {
    enum GameMode { case SURVIVAL; case CREATIVE; case ADVENTURE; case SPECTATOR; }
}
namespace pocketmine {
    use pocketmine\network\mcpe\ServerPongData;
    use pocketmine\network\query\QueryInfo;
    use pocketmine\player\GameMode;
    require __DIR__ . '/../../src/network/mcpe/ServerPongData.php';
    require __DIR__ . '/../../src/network/query/QueryInfo.php';
    require __DIR__ . '/../../src/VersionInfo.php';
    require __DIR__ . '/../../generated/YmlServerProperties.php';
    require __DIR__ . '/../../src/utils/Utils.php';

    final class Server {
        public function __construct(private array $data) {}
        public function getQueryInformation(): QueryInfo { return new QueryInfo($this); }
        public function getName(): string { return VersionInfo::NAME; }
        public function getMotd(): string { return $this->data['motd']; }
        public function getGamemode(): GameMode { return constant(GameMode::class . '::' . $this->data['mode']); }
        public function getOnlineMode(): bool { return $this->data['online']; }
        public function getPort(): int { return $this->data['port']; }
        public function getPortV6(): int { return $this->data['port6']; }
        public function getConfigGroup(): self { return $this; }
        public function getPropertyBool(string $name, bool $default): bool { return $default; }
        public function getPluginManager(): self { return $this; }
        public function getPlugins(): array { return []; }
        public function getOnlinePlayers(): array { return []; }
        public function getVersion(): string { return 'v26.70'; }
        public function getPocketMineVersion(): string { return VersionInfo::BASE_VERSION . '+dev'; }
        public function getWorldManager(): self { return $this; }
        public function getDefaultWorld(): self { return $this; }
        public function getDisplayName(): string { return 'world'; }
        public function getMaxPlayers(): int { return 20; }
        public function hasWhitelist(): bool { return false; }
        public function getIp(): string { return '127.0.0.1'; }
    }

    $data = json_decode(stream_get_contents(STDIN), true, 8, JSON_THROW_ON_ERROR);
    $server = new Server($data);
    $info = $server->getQueryInformation();
    echo json_encode(array_map('bin2hex', [
        ServerPongData::build($server, $server->getMotd(), $data['id']),
        $info->getShortQuery(),
        $info->getLongQuery(),
    ]));
}
