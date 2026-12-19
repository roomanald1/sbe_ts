import {
  CellStyleModule,
  ClientSideRowModelApiModule,
  ColumnApiModule,
  ModuleRegistry,
  NumberFilterModule,
  RowAutoHeightModule,
  RowStyleModule,
  TextFilterModule,
  TooltipModule,
} from 'ag-grid-community';

ModuleRegistry.registerModules([
  CellStyleModule,
  ClientSideRowModelApiModule,
  ColumnApiModule,
  NumberFilterModule,
  RowAutoHeightModule,
  RowStyleModule,
  TextFilterModule,
  TooltipModule,
]);
