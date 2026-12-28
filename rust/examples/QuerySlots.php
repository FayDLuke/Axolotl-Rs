<?php
declare(strict_types=1);

namespace Example;

use pocketmine\event\Listener;
use pocketmine\event\server\QueryRegenerateEvent;
use pocketmine\plugin\PluginBase;

final class QuerySlots extends PluginBase implements Listener {
    protected function onEnable(): void {
        $this->getServer()->getPluginManager()->registerEvents($this, $this);
    }

    public function onQuery(QueryRegenerateEvent $event): void {
        $info = $event->getQueryInfo();
        $info->setMaxPlayerCount($info->getMaxPlayerCount() + 2);
    }
}
