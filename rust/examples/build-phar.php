<?php
declare(strict_types=1);

if ($argc !== 2 || file_exists($argv[1])) {
    throw new RuntimeException('Provide an unused output path ending in .phar');
}
$archive = new Phar($argv[1]);
$archive->addFromString('plugin.yml', <<<'YAML'
name: QuerySlots
version: 1.0.0
main: Example\QuerySlots
api: 5.0.0
YAML);
$archive->addFile(__DIR__ . '/QuerySlots.php', 'src/Example/QuerySlots.php');
$archive->setStub('<?php __HALT_COMPILER();');
